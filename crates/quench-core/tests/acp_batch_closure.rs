//! Regression coverage for ACP compression of Quench's original assistant tool batches.
//! Partial ranges must be rejected instead of silently hiding unselected sibling results.
use quench_core::acp::{
    AcpConfig, AcpKernel, ApplyCompressionResult, CompressionState, CoreMessage,
    MessageContentStore, RenderStrategy, core_to_quench_messages, parse_compress_args, prune,
    quench_messages_to_core,
};
use quench_core::{Message, ToolCall};
use serde_json::json;

fn call(id: &str, name: &str) -> ToolCall {
    ToolCall {
        id: id.into(),
        name: name.into(),
        arguments: "{}".into(),
    }
}

fn fixture(second_name: Option<&str>, second_result: bool, assistant_text: &str) -> Vec<Message> {
    let one = call("one", "read_file");
    let two = call("two", second_name.unwrap_or("read_file"));
    let calls = if second_name.is_some() {
        vec![one.clone(), two.clone()]
    } else {
        vec![one.clone()]
    };
    let mut messages = vec![
        Message::system("System instructions retained"),
        Message::user("Inspect the source files and retain every finding"),
        Message::assistant_with_reasoning(
            assistant_text,
            Some("Reasoning for the batch".into()),
            calls,
        ),
        Message::tool(&one, "EXACT FIRST RESULT"),
    ];
    if second_name.is_some() && second_result {
        messages.push(Message::tool(&two, "EXACT UNSELECTED SIBLING FACT"));
    }
    messages.push(Message::assistant("Later answer", vec![]));
    messages.push(Message::user("Latest user instruction stays visible"));
    messages
}

fn setup(
    original: &[Message],
    protected_recent: usize,
) -> (Vec<CoreMessage>, CompressionState, AcpConfig) {
    let cores = quench_messages_to_core(original);
    let mut config = AcpConfig::default_for_window(100_000);
    config.preserve_recent_messages = protected_recent;
    config.preserve_recent_tokens = 1;
    config.compress.min_summary_length = 10;
    let mut state = CompressionState::new();
    let mut store = MessageContentStore::new();
    AcpKernel::process_turn(
        &cores,
        &mut state,
        &mut store,
        &config,
        None,
        RenderStrategy::TextPlusToolResult,
    );
    (cores, state, config)
}

fn fold(
    cores: &[CoreMessage],
    state: &mut CompressionState,
    config: &AcpConfig,
    start: &str,
    end: &str,
) -> ApplyCompressionResult {
    let start = state.message_refs.by_raw.get(start).expect("start ref");
    let end = state.message_refs.by_raw.get(end).expect("end ref");
    let parsed = parse_compress_args(
        &json!({"content": format!("{start}–{end} selected\n- Summary only for the selected complete range.")}),
        None,
    );
    assert_eq!(parsed.ranges.len(), 1);
    AcpKernel::apply_compression(&parsed.ranges, cores, state, config)
}

fn assert_rejected_and_retained(
    original: &[Message],
    cores: &[CoreMessage],
    state: &CompressionState,
    result: &ApplyCompressionResult,
) {
    assert_eq!(
        result.blocks_created, 0,
        "must not silently expand a model-authored partial summary"
    );
    assert!(
        result
            .errors
            .iter()
            .any(|e| e.contains("whole completed assistant tool batch")),
        "{:?}",
        result.errors
    );
    assert!(state.blocks.is_empty());
    assert!(state.archived_messages.is_empty());
    assert_eq!(state.stats.compression_count, 0);
    let pruned = prune(cores, state);
    assert_eq!(
        pruned.iter().map(|m| (&m.id, &m.text)).collect::<Vec<_>>(),
        cores.iter().map(|m| (&m.id, &m.text)).collect::<Vec<_>>()
    );
    let wire = core_to_quench_messages(original[0].content.clone(), original, &pruned, None);
    assert_eq!(
        wire.iter().map(Message::to_openai).collect::<Vec<_>>(),
        original.iter().map(Message::to_openai).collect::<Vec<_>>(),
        "rejected range must retain the exact original wire-visible journal projection"
    );
}

#[test]
fn partial_parallel_pair_rejected_without_losing_unselected_sibling() {
    let original = fixture(Some("read_file"), true, "");
    let (cores, mut state, config) = setup(&original, 1);
    let r = fold(&cores, &mut state, &config, "q_t_3", "q_t_3");
    assert_rejected_and_retained(&original, &cores, &state, &r);
}

#[test]
fn assistant_text_only_cannot_hide_its_tool_batch() {
    let original = fixture(Some("read_file"), true, "VISIBLE ASSISTANT TEXT");
    let (cores, mut state, config) = setup(&original, 1);
    let r = fold(&cores, &mut state, &config, "q_a_2", "q_a_2");
    assert_rejected_and_retained(&original, &cores, &state, &r);
}

#[test]
fn incomplete_parallel_batch_stays_uncompressed() {
    let original = fixture(Some("read_file"), false, "");
    let (cores, mut state, config) = setup(&original, 1);
    let r = fold(&cores, &mut state, &config, "q_t_3", "q_t_3");
    assert_rejected_and_retained(&original, &cores, &state, &r);
}

#[test]
fn protected_sibling_cannot_be_claimed_through_other_pair_or_full_raw_range() {
    let original = fixture(Some("read_file"), true, "");
    let (cores, mut state, config) = setup(&original, 3);
    let r = fold(&cores, &mut state, &config, "q_t_3", "q_t_3");
    assert_rejected_and_retained(&original, &cores, &state, &r);
    let r = fold(&cores, &mut state, &config, "q_a_2#one", "q_t_4");
    assert_rejected_and_retained(&original, &cores, &state, &r);
}

#[test]
fn containing_native_pair_does_not_fold_sibling_acp_call() {
    let original = fixture(Some("compress"), true, "");
    let (cores, mut state, config) = setup(&original, 1);
    let r = fold(&cores, &mut state, &config, "q_a_2#one", "q_t_4");
    assert_rejected_and_retained(&original, &cores, &state, &r);
}

#[test]
fn entire_closed_parallel_batch_folds_and_archives_all_components_and_results() {
    let original = fixture(Some("read_file"), true, "VISIBLE ASSISTANT TEXT");
    let (cores, mut state, config) = setup(&original, 1);
    let r = fold(&cores, &mut state, &config, "q_a_2", "q_t_4");
    assert_eq!(r.blocks_created, 1, "{:?}", r.errors);
    assert!(r.errors.is_empty());
    for id in ["q_a_2", "q_a_2#one", "q_a_2#two", "q_t_3", "q_t_4"] {
        assert!(
            state.archived_messages.contains_key(id),
            "missing archive {id}"
        );
        assert!(
            state.covered_message_ids().contains(id),
            "missing coverage {id}"
        );
    }
    assert_eq!(state.archived_messages["q_t_3"].text, "EXACT FIRST RESULT");
    assert_eq!(
        state.archived_messages["q_t_4"].text,
        "EXACT UNSELECTED SIBLING FACT"
    );
    let pruned = prune(&cores, &state);
    let wire = core_to_quench_messages(original[0].content.clone(), &original, &pruned, None);
    assert!(
        wire.iter()
            .all(|m| m.tool_calls.is_empty() && m.tool_call_id.is_none())
    );
    assert_eq!(wire[0].content, original[0].content);
    assert!(wire.iter().any(|m| m.content == original[1].content));
    assert!(
        wire.iter()
            .any(|m| m.content == original.last().unwrap().content)
    );
}

#[test]
fn single_completed_call_can_keep_existing_pair_expansion() {
    let original = fixture(None, false, "");
    let (cores, mut state, config) = setup(&original, 1);
    let r = fold(&cores, &mut state, &config, "q_t_3", "q_t_3");
    assert_eq!(r.blocks_created, 1, "{:?}", r.errors);
    assert!(state.archived_messages.contains_key("q_a_2#one"));
    assert_eq!(state.archived_messages["q_t_3"].text, "EXACT FIRST RESULT");
}

#[test]
fn separate_partial_ranges_in_one_compression_call_are_not_merged_into_an_unauthorized_summary() {
    let original = fixture(Some("read_file"), true, "");
    let (cores, mut state, config) = setup(&original, 1);
    let a = state.message_refs.by_raw["q_t_3"].clone();
    let b = state.message_refs.by_raw["q_t_4"].clone();
    let parsed = parse_compress_args(
        &json!({"content": format!("{a}–{a} first\n- Only first result.\n\n{b}–{b} second\n- Only second result.")}),
        None,
    );
    assert_eq!(parsed.ranges.len(), 2);
    let r = AcpKernel::apply_compression(&parsed.ranges, &cores, &mut state, &config);
    assert_rejected_and_retained(&original, &cores, &state, &r);
}

#[test]
fn old_block_boundary_cannot_sweep_newly_protected_raw_tool_batch() {
    let one = call("one", "read_file");
    let two = call("two", "read_file");
    let original = vec![
        Message::system("System instructions retained"),
        Message::user("Old request"),
        Message::assistant("Completed older prose available for compression", vec![]),
        Message::user("Inspect two files now"),
        Message::assistant_with_reasoning(
            "",
            Some("keep new reasoning".into()),
            vec![one.clone(), two.clone()],
        ),
        Message::tool(&one, "FIRST PROTECTED BATCH RESULT"),
        Message::tool(&two, "SECOND PROTECTED BATCH RESULT"),
        Message::assistant("Later answer", vec![]),
        Message::user("Newest user instruction"),
    ];
    let (cores, mut state, config) = setup(&original, 3);
    let old = fold(&cores, &mut state, &config, "q_a_2", "q_a_2");
    assert_eq!(old.blocks_created, 1, "{:?}", old.errors);
    let existing_block = old.created_block_ids[0].clone();
    let end = state.message_refs.by_raw["q_t_6"].clone();
    let parsed = parse_compress_args(
        &json!({"content": format!("{existing_block}–{end} unsafe boundary\n- Summary claims an old block and newly protected raw tool results.")}),
        None,
    );
    assert_eq!(parsed.ranges.len(), 1);
    let rejected = AcpKernel::apply_compression(&parsed.ranges, &cores, &mut state, &config);
    assert_eq!(rejected.blocks_created, 0);
    assert!(
        rejected
            .errors
            .iter()
            .any(|e| e.contains("whole completed assistant tool batch"))
    );
    assert_eq!(state.blocks.len(), 1);
    assert!(state.blocks[0].active);
    assert!(!state.archived_messages.contains_key("q_t_5"));
    assert!(!state.archived_messages.contains_key("q_t_6"));
    let visible = prune(&cores, &state);
    assert!(visible.iter().any(|m| m.id == "q_t_5"));
    assert!(visible.iter().any(|m| m.id == "q_t_6"));
}
