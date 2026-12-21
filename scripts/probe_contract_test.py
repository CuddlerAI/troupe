import json
import unittest

from scripts.probe_contract import missing_fields, sanitize_hook, sanitize_screen, sanitize_transcript


class ProbeContractTest(unittest.TestCase):
    def test_fake_top_level_keys_must_be_present_even_if_nested_or_renamed(self):
        fake = {"hookEventName": "Stop", "fullyIdle": True}
        self.assertEqual(missing_fields(fake, {**fake, "new": {}}), [])
        self.assertEqual(missing_fields(fake, {"hook_event_name": "Stop", "x": fake}),
                         ["fullyIdle", "hookEventName"])

    def test_hook_exports_only_known_shapes_and_protocol_values(self):
        private = "PRIVATE_VALUE"
        payload = {"hookEventName": "Stop", "fullyIdle": True,
                   "conversationId": private, "transcriptPath": "C:\\Users\\" + private,
                   "modelName": private, "lastUserInput": private,
                   "workspacePaths": ["/Users/" + private], private: private,
                   "token": private, "background_tasks": [{private: private}],
                   "terminationReason": {"token": private}}
        fixture = {"hookEventName": "Stop", "fullyIdle": False, "conversationId": "@session",
                   "transcriptPath": "@path", "modelName": "sample", "lastUserInput": "request",
                   "workspacePaths": ["@cwd"], "background_tasks": [], "terminationReason": ""}
        sample = sanitize_hook(payload, fixture)
        self.assertEqual(set(sample), set(fixture))
        self.assertEqual(sample["workspacePaths"], ["redacted"])
        self.assertEqual(sample["background_tasks"], [])
        self.assertEqual((sample["hookEventName"], sample["fullyIdle"]), ("Stop", True))
        self.assertNotIn(private, json.dumps(sample))
        self.assertNotIn("token", json.dumps(sample))

    def test_transcripts_keep_message_shapes_and_remove_free_text_and_metadata(self):
        private = "PRIVATE_VALUE"
        cases = [
            ("claude", {"type": "assistant", "message": {"content": [
                {"type": "text", "text": private, "extra": private}]}},
             {"type": "assistant", "message": {"content": [{"type": "text", "text": "redacted"}]}}),
            ("codex", {"type": "response_item", "payload": {"type": "message", "role": "user",
                "content": [{"type": "input_text", "text": "Reply with exactly PROBE_OK."}]}},
             {"type": "response_item", "payload": {"type": "message", "role": "user",
                "content": [{"type": "input_text", "text": "Reply with exactly PROBE_OK."}]}}),
            ("agy", {"type": "USER_INPUT", "step_index": 9, "content":
                "<USER_REQUEST>\nReply with exactly PROBE_OK.\n</USER_REQUEST>\n" + private},
             {"type": "USER_INPUT", "step_index": 0, "content":
                "<USER_REQUEST>\nReply with exactly PROBE_OK.\n</USER_REQUEST>"}),
        ]
        for cli, record, want in cases:
            with self.subTest(cli=cli):
                sample = sanitize_transcript(cli, [{"type": "session_meta", private: private},
                                                   {**record, private: private}], [1])
                self.assertEqual(sample, [want])

    def test_transcript_exports_only_records_identified_as_dialogue(self):
        private = "PRIVATE_VALUE"
        prompt = "Reply with exactly PROBE_OK."
        user = {"type": "user", "message": {"content": prompt}}
        reply = {"type": "assistant", "message": {"content": "PROBE_OK"}}
        ignored = [{**user, flag: True, "message": {"content": private}}
                   for flag in ("isMeta", "isSidechain", "isCompactSummary")]
        self.assertEqual(sanitize_transcript("claude", [*ignored, user, reply], [3, 4]),
                         [user, reply])
        user = {"type": "response_item", "payload": {"type": "message", "role": "user",
                "content": [{"type": "input_text", "text": prompt}]}}
        injected = {"type": "response_item", "payload": {**user["payload"],
                    "content": [{"type": "input_text", "text": private}],
                    "internal_chat_message_metadata_passthrough": {"content_item_kinds": [private]}}}
        reply = {"type": "response_item", "payload": {"type": "message", "role": "assistant",
                 "content": [{"type": "output_text", "text": "PROBE_OK"}]}}
        sample = sanitize_transcript("codex", [injected, user, reply], [1, 2])
        self.assertEqual(sample, [user, reply])

    def test_screen_keeps_cli_input_shape_and_hides_titles_paths_and_drafts(self):
        cases = [
            ("agy", "PRIVATE\n─────\n> Auto mode: edits & safe...\n─────\nPRIVATE",
             "redacted\n─────\n> Auto mode: edits & safe...\n─────\nredacted"),
            ("claude", "PRIVATE\n❯ PRIVATE", "redacted\n❯ redacted"),
            ("codex", "PRIVATE\n› Ask Codex to do anything", "redacted\n› Ask Codex to do anything"),
            ("codex", "› PRIVATE\n» Ask Codex to do anything\n» PRIVATE",
             "› redacted\n» Ask Codex to do anything\n» redacted"),
            ("codex", "  » Ask Codex to do anything", "redacted"),
            ("agy", "» Ask Codex to do anything", "redacted"),
            ("claude", "» Ask Codex to do anything", "redacted"),
        ]
        for cli, screen, want in cases:
            with self.subTest(cli=cli):
                self.assertEqual(sanitize_screen(cli, screen), want)

    def test_split_codex_probe_messages_replay_without_exporting_private_text(self):
        private = "PRIVATE_VALUE"
        for role, kind, parts in [
            ("user", "input_text", ["Reply with ", "exactly PROBE_OK."]),
            ("assistant", "output_text", ["PROBE", "_OK"]),
        ]:
            with self.subTest(role=role):
                blocks = [{"type": kind, "text": part} for part in parts]
                payload = {"type": "message", "role": role,
                           "content": [blocks[0], {"type": "text", "text": private}, blocks[1]]}
                record = {"type": "response_item", "payload": payload}
                result = sanitize_transcript("codex", [record], [0])
                self.assertEqual(result[0]["payload"]["content"], blocks)
                payload["content"].append({"type": kind, "text": private})
                result = sanitize_transcript("codex", [record], [0])
                self.assertNotIn(private, json.dumps(result))

    def test_verified_claude_pasted_request_keeps_the_message_container(self):
        prompt = "Reply with exactly PROBE_OK."
        wrapped = f'<pasted_content id="a012">\n{prompt}\n</pasted_content id="a012">'
        for content, expected in [
            (wrapped, prompt),
            ([{"type": "text", "text": wrapped}], [{"type": "text", "text": prompt}]),
        ]:
            with self.subTest(content=content):
                record = {"type": "user", "message": {"content": content}}
                sample = sanitize_transcript("claude", [record], [0])
                self.assertEqual(sample[0]["message"]["content"], expected)
