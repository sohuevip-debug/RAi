//! Deterministic, dimension-aware arithmetic for native CAD parameters.
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dimension { Scalar, Length, Angle }

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ExpressionQuantity { pub value: f64, pub dimension: Dimension }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpressionError { pub message: String }
impl std::fmt::Display for ExpressionError { fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(&self.message) } }
impl std::error::Error for ExpressionError {}

/// Evaluate while preserving physical dimensions (length is normalized to mm,
/// angle to radians). Named variables retain their original dimensions.
pub fn evaluate_quantity(source: &str, variables: &BTreeMap<String, ExpressionQuantity>) -> Result<ExpressionQuantity, ExpressionError> {
    let mut p = Parser { source, cursor: 0, variables };
    let q = p.expression()?; p.whitespace();
    if p.cursor != source.len() { return p.fail("unexpected trailing input"); }
    if !q.value.is_finite() { return p.fail("expression result is not finite"); }
    Ok(q)
}

/// Extract named parameter references without treating supported unit suffixes as names.
pub fn referenced_identifiers(source: &str) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let mut token = String::new();
    let mut previous_was_number = false;
    let flush = |token: &mut String, previous_was_number: &mut bool, names: &mut BTreeSet<String>| {
        if token.is_empty() { return; }
        let starts_number = token.chars().next().is_some_and(|c| c.is_ascii_digit() || c == '.');
        let is_unit = matches!(token.as_str(), "mm" | "cm" | "m" | "in" | "ft" | "deg" | "rad");
        if starts_number {
            *previous_was_number = true;
        } else {
            if !(*previous_was_number && is_unit) {
                names.insert(std::mem::take(token));
            } else {
                token.clear();
            }
            *previous_was_number = false;
        }
    };
    for ch in source.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '.' {
            token.push(ch);
        } else {
            flush(&mut token, &mut previous_was_number, &mut names);
            if !ch.is_whitespace() { previous_was_number = false; }
        }
    }
    flush(&mut token, &mut previous_was_number, &mut names);
    names
}

/// Backwards-compatible scalar-only evaluator.
pub fn evaluate(source: &str, variables: &BTreeMap<String, f64>) -> Result<f64, ExpressionError> {
    let typed = variables.iter().map(|(k,v)| (k.clone(), ExpressionQuantity { value:*v, dimension:Dimension::Scalar })).collect();
    let result = evaluate_quantity(source, &typed)?;
    Ok(result.value)
}

struct Parser<'a> { source: &'a str, cursor: usize, variables: &'a BTreeMap<String, ExpressionQuantity> }
impl Parser<'_> {
    fn fail<T>(&self, m: &str) -> Result<T, ExpressionError> { Err(ExpressionError { message: format!("{m} at byte {}", self.cursor) }) }
    fn peek(&self) -> Option<char> { self.source[self.cursor..].chars().next() }
    fn bump(&mut self) -> Option<char> { let c=self.peek()?; self.cursor+=c.len_utf8(); Some(c) }
    fn whitespace(&mut self) { while self.peek().is_some_and(char::is_whitespace) { self.bump(); } }
    fn consume(&mut self, c: char) -> bool { self.whitespace(); if self.peek()==Some(c) { self.bump(); true } else { false } }
    fn expression(&mut self) -> Result<ExpressionQuantity,ExpressionError> {
        let mut a=self.term()?;
        loop { if self.consume('+') { a=add(a,self.term()?,1.0)?; }
        else if self.consume('-') { a=add(a,self.term()?,-1.0)?; } else{return Ok(a)} }
    }
    fn term(&mut self)->Result<ExpressionQuantity,ExpressionError>{
        let mut a=self.unary()?;
        loop { if self.consume('*'){a=multiply(a,self.unary()?,false)?} else if self.consume('/'){a=multiply(a,self.unary()?,true)?} else{return Ok(a)} }
    }
    fn unary(&mut self)->Result<ExpressionQuantity,ExpressionError>{if self.consume('+'){self.unary()}else if self.consume('-'){let mut q=self.unary()?;q.value = -q.value;Ok(q)}else{self.atom()}}
    fn atom(&mut self)->Result<ExpressionQuantity,ExpressionError>{
        self.whitespace();
        if self.consume('('){let q=self.expression()?;if !self.consume(')'){return self.fail("expected closing parenthesis")}return Ok(q)}
        let start=self.cursor;
        if let Some(value)=self.number(){
            let u=self.cursor; while self.peek().is_some_and(|c|c.is_ascii_alphabetic()){self.bump();}
            let (scale,dimension)=match &self.source[u..self.cursor] {
                ""=>(1.0,Dimension::Scalar),"mm"=>(1.0,Dimension::Length),"cm"=>(10.0,Dimension::Length),
                "m"=>(1000.0,Dimension::Length),"in"=>(25.4,Dimension::Length),"ft"=>(304.8,Dimension::Length),
                "deg"=>(std::f64::consts::PI/180.0,Dimension::Angle),"rad"=>(1.0,Dimension::Angle),
                _=>return self.fail("unknown unit suffix")};
            return Ok(ExpressionQuantity{value:value*scale,dimension});
        }
        self.cursor=start;
        if self.peek().is_some_and(|c|c.is_ascii_alphabetic()||c=='_'){
            while self.peek().is_some_and(|c|c.is_ascii_alphanumeric()||c=='_'){self.bump();}
            let name=&self.source[start..self.cursor];
            return self.variables.get(name).copied().ok_or_else(||ExpressionError{message:format!("unknown parameter '{name}'")});
        }
        self.fail("expected number, parameter, or parenthesized expression")
    }
    fn number(&mut self)->Option<f64>{
        let start=self.cursor;let mut digits=0;
        while self.peek().is_some_and(|c|c.is_ascii_digit()){self.bump();digits+=1}
        if self.peek()==Some('.'){self.bump();while self.peek().is_some_and(|c|c.is_ascii_digit()){self.bump();digits+=1}}
        if digits==0{self.cursor=start;return None}
        if matches!(self.peek(),Some('e'|'E')){let e=self.cursor;self.bump();if matches!(self.peek(),Some('+'|'-')){self.bump()}
            let es=self.cursor;while self.peek().is_some_and(|c|c.is_ascii_digit()){self.bump()}if self.cursor==es{self.cursor=e}}
        self.source[start..self.cursor].parse().ok()
    }
}
fn add(a:ExpressionQuantity,b:ExpressionQuantity,sign:f64)->Result<ExpressionQuantity,ExpressionError>{
    if a.dimension!=b.dimension{return Err(ExpressionError{message:"cannot add or subtract values with different physical dimensions".into()})}
    Ok(ExpressionQuantity{value:a.value+sign*b.value,dimension:a.dimension})
}
fn multiply(a:ExpressionQuantity,b:ExpressionQuantity,divide:bool)->Result<ExpressionQuantity,ExpressionError>{
    if divide&&b.value==0.0{return Err(ExpressionError{message:"division by zero".into()})}
    let dim=if divide{match(a.dimension,b.dimension){(x,Dimension::Scalar)=>x,(x,y)if x==y=>Dimension::Scalar,_=>return Err(ExpressionError{message:"incompatible dimensions in division".into()})}}
    else{match(a.dimension,b.dimension){(Dimension::Scalar,x)|(x,Dimension::Scalar)=>x,_=>return Err(ExpressionError{message:"multiplication of two dimensional values is unsupported".into()})}};
    let value=if divide{a.value/b.value}else{a.value*b.value};
    if !value.is_finite(){return Err(ExpressionError{message:"expression result is not finite".into()})}
    Ok(ExpressionQuantity{value,dimension:dim})
}
#[cfg(test)] mod tests{
 use super::*;
 #[test]fn precedence_and_names(){let v=BTreeMap::from([("wall".into(),ExpressionQuantity{value:2.0,dimension:Dimension::Scalar})]);assert_eq!(evaluate("2 * (wall + 3)",&BTreeMap::from([("wall".into(),2.0)])).unwrap(),10.0);assert_eq!(evaluate_quantity("wall + 3 mm",&BTreeMap::from([("wall".into(),ExpressionQuantity{value:2.0,dimension:Dimension::Length})])).unwrap(),ExpressionQuantity{value:5.0,dimension:Dimension::Length});let _=v;}
 #[test]fn lengths_normalize(){let v=BTreeMap::new();assert_eq!(evaluate("2 cm + 5 mm",&v).unwrap(),25.0);assert_eq!(evaluate_quantity("2 cm + 5 mm",&BTreeMap::new()).unwrap().dimension,Dimension::Length);assert_eq!(evaluate_quantity("1 in + 1 ft",&BTreeMap::new()).unwrap().value,330.2);}
 #[test]fn angles_normalize(){assert!((evaluate_quantity("180 deg",&BTreeMap::new()).unwrap().value-std::f64::consts::PI).abs()<1e-12)}
 #[test]fn rejects_bad_units_names_and_division(){let v=BTreeMap::new();assert!(evaluate_quantity("2 mm + 3 deg",&v).is_err());assert!(evaluate_quantity("missing + 1",&v).is_err());assert!(evaluate_quantity("1 / 0",&v).is_err())}
 #[test]fn reference_extraction_ignores_numbers_and_units(){let refs=referenced_identifiers("depth = wall * 2 + 3 mm + turn / 2");assert_eq!(refs,BTreeSet::from(["depth".to_string(),"wall".to_string(),"turn".to_string()]));let unit_named_parameter=referenced_identifiers("m + 2 mm");assert_eq!(unit_named_parameter,BTreeSet::from(["m".to_string()]));let multiplied=referenced_identifiers("2 * m");assert_eq!(multiplied,BTreeSet::from(["m".to_string()]));}
 #[test]fn rejects_trailing_and_overflow(){let v=BTreeMap::new();assert!(evaluate_quantity("2 mm garbage",&v).is_err());assert!(evaluate_quantity("1e999",&v).is_err())}
}
