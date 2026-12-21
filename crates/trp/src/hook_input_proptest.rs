use super::read_hook_fields;
use proptest::prelude::*;
use serde_json::json;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    #[test]
    fn hook_rejects_damaged_json_and_retains_the_unicode_output_tail(
        noise in prop::collection::vec(any::<u8>(), 0..96),
        cut in any::<u16>(),
        camel_case in any::<bool>(),
        repeats in prop_oneof![0..8usize, 1350usize..1380, 21845usize..21855],
    ) {
        let event_key = if camel_case { "hookEventName" } else { "hook_event_name" };
        let text = format!("{}{}\x1b]7501;", "€".repeat(repeats), String::from_utf8_lossy(&noise));
        let mut payload = if camel_case {
            json!({"toolCall":{"args":{"CommandLine":"pwd"},"result":{"stdout":text}}})
        } else {
            json!({"tool_input":{"command":"pwd"},"tool_response":{"stdout":text}})
        };
        payload[event_key] = json!("PostToolUse");
        let bytes = serde_json::to_vec(&payload).unwrap();
        let fields = read_hook_fields("hook", bytes.as_slice()).unwrap();
        prop_assert_eq!(trp::hook::event_name(&fields), Some("PostToolUse"));
        prop_assert_eq!(&fields["command"], "pwd");
        let output = fields["output"].as_str().unwrap();
        prop_assert!(text.ends_with(output));
        prop_assert!(output.len() <= 4096);
        if let Some(omitted) = text.strip_suffix(output).unwrap().chars().next_back() {
            prop_assert!(output.len() + omitted.len_utf8() > 4096);
        }
        prop_assert!(read_hook_fields("hook", &bytes[..usize::from(cut) % bytes.len()]).is_err());

        let invalid = [b"{\"model\":\"".as_slice(), &noise, b"\xf0\x9f\"}"].concat();
        prop_assert!(read_hook_fields("hook", invalid.as_slice()).is_err());
        payload[event_key] = json!({"nested":[null,{}]});
        let encoded = serde_json::to_vec(&payload).unwrap();
        let fields = read_hook_fields("hook", encoded.as_slice()).unwrap();
        prop_assert!(trp::hook::event_name(&fields).is_none() && fields.get("output").is_none());
    }
}
