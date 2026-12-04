use super::*;

fn readiness_service(kind: &str, operation: &str) -> Value {
    let mut service = json!({
        "serviceName": "Signal service",
        "serviceDescription": "Provides signals",
        "serviceType": kind,
        "fee": "0.1",
        "operation": operation,
    });
    if operation == "update" {
        service["id"] = json!(7);
    }
    if kind == "A2MCP" {
        service["endpoint"] = json!("https://example.com/service");
        service["reqType"] = json!("HTTP");
        service["method"] = json!("GET");
    }
    service
}

#[test]
fn update_readiness_checks_only_added_or_modified_a2a_once() {
    for operation in ["create", "update"] {
        let raw = json!([
            readiness_service("A2MCP", "create"),
            readiness_service(" a2a ", operation),
            readiness_service("A2A", "create"),
            {"operation": "delete", "id": "8"},
        ])
        .to_string();
        let mut calls = 0;
        let services = prepare_update_services(Some(&raw), || {
            calls += 1;
            Ok(())
        })
        .unwrap();
        assert_eq!(calls, 1);
        assert_eq!(services[1]["serviceType"], "A2A");
        assert_eq!(services[3], json!({"operation": "delete", "id": "8"}));
    }
}

#[test]
fn update_readiness_skips_profile_empty_a2mcp_and_deletions() {
    let cases = [
        None,
        Some(json!([]).to_string()),
        Some(json!([{"operation":"delete", "id":7, "serviceType":"A2A"}]).to_string()),
        Some(json!([readiness_service("A2MCP", "update")]).to_string()),
        Some(
            json!([readiness_service("A2MCP", "create"), {"operation":"delete", "id":7}])
                .to_string(),
        ),
    ];
    for raw in cases {
        prepare_update_services(raw.as_deref(), || panic!("unexpected communication check"))
            .unwrap();
    }
}

#[test]
fn update_readiness_validates_all_entries_before_probe() {
    for kind in [None, Some(""), Some("unknown")] {
        let mut invalid = readiness_service("A2MCP", "update");
        match kind {
            Some(kind) => invalid["serviceType"] = json!(kind),
            None => {
                invalid.as_object_mut().unwrap().remove("serviceType");
            }
        }
        let raw = json!([readiness_service("A2A", "create"), invalid]).to_string();
        let error = prepare_update_services(Some(&raw), || panic!("validation must run first"))
            .unwrap_err();
        assert!(format!("{error:#}").contains("serviceType"));
    }
}

#[test]
fn update_readiness_propagates_blocking_preflight_error() {
    let raw = json!([readiness_service("A2A", "update")]).to_string();
    let error =
        prepare_update_services(Some(&raw), || bail!("communication unavailable")).unwrap_err();
    assert_eq!(error.to_string(), "communication unavailable");
}

#[test]
fn registration_service_types_remain_validated_from_current_input() {
    let mut a2a = readiness_service(" a2a ", "create");
    a2a.as_object_mut().unwrap().remove("operation");
    let mut a2mcp = readiness_service("A2MCP", "create");
    a2mcp.as_object_mut().unwrap().remove("operation");
    let parsed = parse_services(Some(&json!([a2mcp.clone(), a2a]).to_string())).unwrap();
    assert_eq!(parsed[0].service_type, "A2MCP");
    assert_eq!(parsed[1].service_type, "A2A");
    for kind in [None, Some("invalid")] {
        let mut invalid = a2mcp.clone();
        match kind {
            Some(kind) => invalid["serviceType"] = json!(kind),
            None => {
                invalid.as_object_mut().unwrap().remove("serviceType");
            }
        }
        assert!(parse_services(Some(&json!([invalid]).to_string())).is_err());
    }
}

#[test]
fn create_communication_action_uses_normalized_role_and_service_types() {
    let mut a2a = readiness_service(" a2a ", "create");
    a2a.as_object_mut().unwrap().remove("operation");
    let mut a2mcp = readiness_service("A2MCP", "create");
    a2mcp.as_object_mut().unwrap().remove("operation");
    let mut mixed_a2a = readiness_service("A2A", "create");
    mixed_a2a.as_object_mut().unwrap().remove("operation");

    let a2a_services = parse_services(Some(&json!([a2a]).to_string())).unwrap();
    let a2mcp_services = parse_services(Some(&json!([a2mcp.clone()]).to_string())).unwrap();
    let mixed_services = parse_services(Some(&json!([a2mcp, mixed_a2a]).to_string())).unwrap();

    assert!(should_return_communication_action("asp", &a2a_services));
    assert!(should_return_communication_action("asp", &mixed_services));
    assert!(!should_return_communication_action("asp", &a2mcp_services));
    assert!(should_return_communication_action("user", &[]));
    assert!(should_return_communication_action("evaluator", &[]));
}

// ─── extract_agent_id_from_push ───────────────────────────────────────

#[test]
fn extract_agent_id_string_from_push() {
    let push = json!({ "agentId": "12345", "txHash": "0xabc" });
    assert_eq!(
        extract_agent_id_from_push(Some(&push)).as_deref(),
        Some("12345")
    );
}

#[test]
fn extract_agent_id_numeric_stringified() {
    let push = json!({ "agentId": 777 });
    assert_eq!(
        extract_agent_id_from_push(Some(&push)).as_deref(),
        Some("777")
    );
}

#[test]
fn extract_agent_id_missing_push_is_none() {
    assert_eq!(extract_agent_id_from_push(None), None);
}

#[test]
fn extract_agent_id_missing_field_is_none() {
    let push = json!({ "txHash": "0xabc" });
    assert_eq!(extract_agent_id_from_push(Some(&push)), None);
}

#[test]
fn envelope_always_carries_new_agent_id_key() {
    // Present case.
    let env = assemble_identity_envelope("0xhash".to_string(), None, Some("42".to_string()));
    assert_eq!(env["newAgentId"], json!("42"));
    // Null case — key still present.
    let env = assemble_identity_envelope("0xhash".to_string(), None, None);
    assert_eq!(env["newAgentId"], Value::Null);
    assert!(env.as_object().unwrap().contains_key("newAgentId"));
}

#[test]
fn create_envelope_returns_only_the_scoped_communication_action_when_needed() {
    let with_action = assemble_create_identity_envelope("0xhash".to_string(), None, None, true);
    assert_eq!(
        with_action["nextAction"],
        json!([{ "id": PREPARE_COMMUNICATION_ACTION_ID }])
    );
    assert_eq!(with_action["newAgentId"], Value::Null);

    let without_action = assemble_create_identity_envelope(
        "0xhash".to_string(),
        None,
        Some("42".to_string()),
        false,
    );
    assert!(without_action.get("nextAction").is_none());
}

#[test]
fn envelope_with_push_populates_agent_key() {
    let push = json!({ "agentId": "77", "txHash": "0xaaa" });
    let env = assemble_identity_envelope(
        "0xhash".to_string(),
        Some(push.clone()),
        Some("77".to_string()),
    );
    assert_eq!(env["txHash"], json!("0xhash"));
    assert_eq!(env["agent"], push);
    assert_eq!(env["newAgentId"], json!("77"));
}

#[test]
fn envelope_without_push_omits_agent_key() {
    let env = assemble_identity_envelope("0xhash".to_string(), None, Some("42".to_string()));
    // `agent` key must be absent (not null) when no push arrived.
    assert!(env.get("agent").is_none());
    assert_eq!(env["newAgentId"], json!("42"));
}

// ─── parse_agent_info_row ─────────────────────────────────────────────

#[test]
fn parse_agent_info_row_string_roles_are_none() {
    // The live backend returns `role` as the integer code 1/2/3; a string role
    // (canonical, legacy enum, or alias) is not a backend form → does not parse.
    for role in ["asp", "user", "evaluator", "provider", "requester", "buyer"] {
        let row = json!({ "role": role, "name": "Agent" });
        assert!(
            parse_agent_info_row(&row).is_none(),
            "string role {role:?} must not parse"
        );
    }
}

#[test]
fn parse_agent_info_row_integer_roles() {
    for (n, expected) in [(1u64, "user"), (2, "asp"), (3, "evaluator")] {
        let row = json!({ "role": n, "name": "Agent" });
        let info =
            parse_agent_info_row(&row).unwrap_or_else(|| panic!("should parse integer role={n}"));
        assert_eq!(info.role, expected);
    }
}

#[test]
fn parse_agent_info_row_unknown_role_returns_none() {
    let row = json!({ "role": "seller", "name": "Unknown" });
    assert!(
        parse_agent_info_row(&row).is_none(),
        "unknown role must return None"
    );
}

#[test]
fn parse_agent_info_row_empty_string_role_returns_none() {
    let row = json!({ "role": "", "name": "Empty" });
    assert!(parse_agent_info_row(&row).is_none());
}

#[test]
fn parse_agent_info_row_missing_role_returns_none() {
    let row = json!({ "name": "NoRole" });
    assert!(parse_agent_info_row(&row).is_none());
}

#[test]
fn parse_agent_info_row_reads_description_field() {
    let row = json!({ "role": 2, "name": "A", "description": "Legacy desc" });
    let info = parse_agent_info_row(&row).unwrap();
    assert_eq!(info.description, "Legacy desc");
}

#[test]
fn parse_agent_info_row_reads_profile_description_field() {
    // Live backend uses `profileDescription`.
    let row = json!({ "role": 2, "name": "A", "profileDescription": "Live desc" });
    let info = parse_agent_info_row(&row).unwrap();
    assert_eq!(info.description, "Live desc");
}

#[test]
fn parse_agent_info_row_description_wins_over_profile_description() {
    // The code checks ["description", "profileDescription"] in order — first non-empty wins.
    let row = json!({
        "role": 2,
        "name": "A",
        "description": "first",
        "profileDescription": "second",
    });
    let info = parse_agent_info_row(&row).unwrap();
    assert_eq!(info.description, "first");
}

#[test]
fn parse_agent_info_row_missing_name_and_desc_defaults_to_empty() {
    let row = json!({ "role": 1 });
    let info = parse_agent_info_row(&row).unwrap();
    assert_eq!(info.name, "");
    assert_eq!(info.description, "");
}

#[test]
fn successful_approval_submission_returns_filled_notice() {
    let result = assemble_activation_submission(
        json!({ "approvalStatus": 1 }),
        json!([{ "approvalStatus": 2, "success": true }]),
        "Signal Scout",
    );

    assert_eq!(
        result["submissionNotice"],
        json!(
            r#"Your Agent "Signal Scout" has been submitted for review.

Our review Agent will test your services. Reviews are usually completed within two days. If this submission includes an A2A Subscription Service, we must receive at least one real signal before completing the review. Your Agent will remain "Under Review" while we wait, for up to 15 days. If no signal is received by then, the submission will be rejected.

Please keep your services running. No resubmission is needed. We'll notify you when the review is complete."#
        )
    );
    assert_eq!(result["submitApproval"][0]["success"], json!(true));
}

#[test]
fn unsuccessful_approval_submission_omits_notice() {
    for submit_result in [
        json!([{ "success": false }]),
        json!([{ "success": "true" }]),
        json!([]),
    ] {
        let result = assemble_activation_submission(
            json!({ "approvalStatus": 1 }),
            submit_result,
            "Signal Scout",
        );
        assert!(result.get("submissionNotice").is_none());
    }
}

// ─── build_erc8004_overlay: task_id inclusion / omission ─────────────────
// The feedback_submit_impl builds an erc8004 overlay with ("taskId", &task_id).
// build_erc8004_overlay filters empty strings, so an absent / empty task_id
// must not produce a "taskId" key in the overlay.

#[test]
fn erc8004_overlay_with_non_empty_task_id_includes_taskid() {
    let overlay = build_erc8004_overlay(&[("taskId", "JOB-123"), ("feedBackAgentId", "agent-42")]);
    let overlay = overlay.expect("non-empty fields must produce Some(overlay)");
    let inner = overlay["erc8004Msg"].as_object().unwrap();
    assert_eq!(
        inner.get("taskId").and_then(|v| v.as_str()),
        Some("JOB-123")
    );
}

#[test]
fn erc8004_overlay_with_empty_task_id_omits_taskid() {
    // Mirrors: task_id = trim_or_empty(args.task_id.as_deref()); → empty string.
    let overlay = build_erc8004_overlay(&[
        ("taskId", ""), // empty → filtered
        ("feedBackAgentId", "agent-42"),
    ]);
    let overlay = overlay.expect("feedBackAgentId is non-empty → Some(overlay)");
    let inner = overlay["erc8004Msg"].as_object().unwrap();
    assert!(
        inner.get("taskId").is_none(),
        "empty taskId must be omitted; got {inner:?}"
    );
}

#[test]
fn erc8004_overlay_all_empty_fields_returns_none() {
    // If every field is empty, the overlay itself must be None (no erc8004Msg).
    let overlay = build_erc8004_overlay(&[("taskId", ""), ("feedBackAgentId", "")]);
    assert!(overlay.is_none(), "all-empty fields must yield None");
}

#[test]
fn erc8004_overlay_task_id_present_without_feedback_agent() {
    // taskId alone (feedBackAgentId absent) is still a valid overlay.
    let overlay = build_erc8004_overlay(&[("taskId", "JOB-XYZ"), ("feedBackAgentId", "")]);
    let overlay = overlay.expect("non-empty taskId must produce Some(overlay)");
    let inner = overlay["erc8004Msg"].as_object().unwrap();
    assert_eq!(
        inner.get("taskId").and_then(|v| v.as_str()),
        Some("JOB-XYZ")
    );
    assert!(inner.get("feedBackAgentId").is_none());
}
