        assert!(!tip.0.is_empty());
    }


    #[test]
    fn feature_dimension_expression_recomputes_occt_and_rejects_wrong_units_atomically() {
        let mut session = NativeModelingSession::new();
        let initial = session.create_rectangle_extrusion(RectExtrudeParameters {
            width: 20.0, height: 10.0, depth: 5.0,
        }).unwrap();
        assert!((initial.volume() - 1_000.0).abs() < 1.0e-6);
        session.set_parameter_expression("wall", "8 mm").unwrap();
        let body_id = BodyId::new(BODY_ID);
        let solids = session.set_feature_parameter_expression_and_recompute(
            &FeatureId::new(EXTRUDE_ID), "distance", "wall",
        ).unwrap();
        assert!((solids[&body_id].volume() - 1_600.0).abs() < 1.0e-6);
        // Only the edited Extrude should be re-evaluated; its unchanged
        // Sketch input must be supplied from the OCCT feature-output cache.
        assert_eq!(session.recompute_cache_stats(), super::super::evaluator::FeatureOutputCacheStats {
            hits: 1, misses: 1, retained_outputs: 2,
        });

        let revision = session.document.revision;
        let error = session.set_feature_parameter_expression_and_recompute(
            &FeatureId::new(EXTRUDE_ID), "distance", "90 deg",
        ).unwrap_err();
        assert!(error.contains("长度量纲"));
        assert_eq!(session.document.revision, revision);
        let unchanged = session.current_body_solid(&body_id).unwrap();
        assert!((unchanged.volume() - 1_600.0).abs() < 1.0e-6);
    }

    #[test]
    fn parameter_update_and_recompute_commits_one_undoable_transaction() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters {
            width: 10.0, height: 10.0, depth: 5.0,
        }).unwrap();
        let body_id = BodyId::new(BODY_ID);
        let solids = session.set_parameter_expression_and_recompute("unused", "3 mm").unwrap();
        assert!((solids[&body_id].volume() - 500.0).abs() < 1.0e-6);
        session.undo_bodies().unwrap();
        assert!(!session.document.parameters.contains_key("unused"));
    }
