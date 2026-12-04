const ROOT: &str = include_str!("../../skills/okx-ai/SKILL.md");
const REGISTER: &str = include_str!("../../skills/okx-ai/references/identity/register.md");
const CLI_REFERENCE: &str =
    include_str!("../../skills/okx-ai/references/identity/identity-cli-reference.md");
const CREATE_IMPL: &str = include_str!("../src/commands/agent_commerce/identity/mutations.rs");

// These are static wiring contracts. Mock continuation behavior is evaluated
// separately with supplied CLI results; these assertions do not model an agent.
#[test]
fn root_delegates_action_semantics_to_the_selected_feature_reference() {
    let contract = ROOT
        .split_once("## CLI Result Contract")
        .expect("root CLI result contract")
        .1;
    assert!(contract.contains("corresponding feature reference's result-handling rules"));
    assert!(contract.contains("Preserve that flow's existing confirmation requirements."));
    assert!(contract.contains("selected feature reference's action and result handling rules"));
}

#[test]
fn registration_business_reference_owns_communication_action_routing() {
    let action_routing = REGISTER
        .split_once("## Action Routing")
        .expect("registration action routing")
        .1
        .split_once("## Flow")
        .expect("registration flow follows action routing")
        .0;
    assert!(action_routing.contains(
        "| `prepare_communication` | [`chat-comm-init.md`](../shared/chat-comm-init.md) |"
    ));

    let post_success = REGISTER
        .split_once("#### 7. Post-success handling")
        .expect("registration post-success section")
        .1;
    assert!(post_success
        .contains("returns exactly `[{\"id\":\"prepare_communication\"}]` in `data.nextAction`"));
    assert!(post_success.contains("Do not show a choice or ask for another confirmation."));
    assert!(post_success.contains("If `nextAction` is absent, skip communication preparation"));
    assert!(post_success.contains("never rerun `agent create`"));
    assert!(!post_success.contains("serviceType"));
    assert!(REGISTER.contains(
        "For every role, only the exact reply `1` to that role's final confirmation card may trigger the single `agent create`."
    ));

    assert!(CLI_REFERENCE.contains("`[{\"id\":\"prepare_communication\"}]`"));
    assert!(CLI_REFERENCE.contains("The field is omitted when no action"));
    assert!(CREATE_IMPL
        .contains("const PREPARE_COMMUNICATION_ACTION_ID: &str = \"prepare_communication\";"));
}

#[test]
fn create_action_is_assembled_only_after_successful_broadcast() {
    let create_impl = CREATE_IMPL
        .split_once("async fn create_impl")
        .expect("agent create implementation")
        .1
        .split_once("// ─── `agent consent`")
        .expect("end of agent create implementation")
        .0;
    let broadcast = create_impl
        .find(".await?;\n\n    let push = wait_for_identity_push")
        .expect("failed create/broadcast returns before success envelope");
    let success_envelope = create_impl
        .find("Ok(assemble_create_identity_envelope(")
        .expect("successful create assembles its optional action");
    assert!(broadcast < success_envelope);
}
