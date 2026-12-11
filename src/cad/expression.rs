//! Deterministic arithmetic expression evaluator for native CAD parameters.
//! No dynamic code execution or external dependencies. Length literals normalize
//! to millimeters and angle literals normalize to radians.
use std::collections::BTreeMap;
#[derive(Debug, Clone, Copy, PartialEq)] struct Quantity { value: f64, dimension: Dimension }
#[derive(Debug, Clone, Copy, PartialEq, Eq)] enum Dimension { Scalar, Length, Angle }
#[derive(Debug, Clone, PartialEq, Eq)] pub struct ExpressionError { pub message: String }
impl std::fmt::Display for ExpressionError { fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(&self.message) } }
impl std::error::Error for ExpressionError {}
pub fn evaluate(source: &str, variables: &BTreeMap<String, f64>) -> Result<f64, ExpressionError> {
    let mut p = Parser { source, cursor: 0, variables };
    let q = p.expression()?; p.whitespace();
    if p.cursor != source.len() { return p.fail("unexpected trailing input"); }
    if !q.value.is_finite() { return p.fail("expression result is not finite"); }
    Ok(q.value)
}
struct Parser<'a> { source: &'a str, cursor: usize, variables: &'a BTreeMap<String, f64> }
impl Parser<'_> {
    fn fail<T>(&self, m: &str) -> Result<T, ExpressionError> { Err(ExpressionError { message: format!("{m} at byte {}", self.cursor) }) }
    fn peek(&self) -> Option<char> { self.source[self.cursor..].chars().next() }
    fn bump(&mut self) -> Option<char> { let c=self.peek()?; self.cursor+=c.len_utf8(); Some(c) }
    fn whitespace(&mut self) { while self.peek().is_some_and(char::is_whitespace) { self.bump(); } }
    fn consume(&mut self, c: char) -> bool { self.whitespace(); if self.peek()==Some(c) { self.bump(); true } else { false } }
    fn expression(&mut self) -> Result<Quantity,ExpressionError> {
        let mut a=self.term()?;
        loop { if self.consume('+') { a=add(a,self.term()?,1.0).map_err(|message|ExpressionError{message})?; }
        else if self.consume('-') { a=add(a,self.term()?,-1.0).map_err(|message|ExpressionError{message})?; } else{return Ok(a)} }
    }
    fn term(&mut self)->Result<Quantity,ExpressionError>{
        let mut a=self.unary()?;
        loop { if self.consume('*'){a=multiply(a,self.unary()?,false)?} else if self.consume('/'){a=multiply(a,self.unary()?,true)?} else{return Ok(a)} }
    }
    fn unary(&mut self)->Result<Quantity,ExpressionError>{if self.consume('+'){self.unary()}else if self.consume('-'){let mut q=self.unary()?;q.value = -q.value;Ok(q)}else{self.atom()}}
    fn atom(&mut self)->Result<Quantity,ExpressionError>{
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
            return Ok(Quantity{value:value*scale,dimension});
        }
        self.cursor=start;
        if self.peek().is_some_and(|c|c.is_ascii_alphabetic()||c=='_'){
            while self.peek().is_some_and(|c|c.is_ascii_alphanumeric()||c=='_'){self.bump();}
            let name=&self.source[start..self.cursor];
            let value=self.variables.get(name).copied().ok_or_else(||ExpressionError{message:format!("unknown parameter '{name}'")})?;
            if !value.is_finite(){return self.fail("parameter value is not finite")}
            return Ok(Quantity{value,dimension:Dimension::Scalar});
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
fn add(a:Quantity,b:Quantity,sign:f64)->Result<Quantity,String>{if a.dimension!=b.dimension{return Err("cannot add or subtract values with different units".into())}Ok(Quantity{value:a.value+sign*b.value,dimension:a.dimension})}
fn multiply(a:Quantity,b:Quantity,divide:bool)->Result<Quantity,ExpressionError>{
    if divide&&b.value==0.0{return Err(ExpressionError{message:"division by zero".into()})}
    let dim=if divide{match(a.dimension,b.dimension){(x,Dimension::Scalar)=>x,(x,y)if x==y=>Dimension::Scalar,_=>return Err(ExpressionError{message:"incompatible units in division".into()})}}
    else{match(a.dimension,b.dimension){(Dimension::Scalar,x)|(x,Dimension::Scalar)=>x,_=>return Err(ExpressionError{message:"multiplication of two dimensional values is unsupported".into()})}};
    let value=if divide{a.value/b.value}else{a.value*b.value};
    if !value.is_finite(){return Err(ExpressionError{message:"expression result is not finite".into()})}
    Ok(Quantity{value,dimension:dim})
}
#[cfg(test)] mod tests{
 use super::*;
 #[test]fn precedence_and_names(){let v=BTreeMap::from([("wall".into(),2.0)]);assert_eq!(evaluate("2 * (wall + 3)",&v).unwrap(),10.0)}
 #[test]fn lengths_normalize(){let v=BTreeMap::new();assert_eq!(evaluate("2 cm + 5 mm",&v).unwrap(),25.0);assert_eq!(evaluate("1 in + 1 ft",&v).unwrap(),330.2)}
 #[test]fn angles_normalize(){assert!((evaluate("180 deg",&BTreeMap::new()).unwrap()-std::f64::consts::PI).abs()<1e-12)}
 #[test]fn rejects_bad_units_names_and_division(){let v=BTreeMap::new();assert!(evaluate("2 mm + 3 deg",&v).is_err());assert!(evaluate("missing + 1",&v).is_err());assert!(evaluate("1 / 0",&v).is_err())}
 #[test]fn rejects_trailing_and_overflow(){let v=BTreeMap::new();assert!(evaluate("2 mm garbage",&v).is_err());assert!(evaluate("1e999",&v).is_err())}
}