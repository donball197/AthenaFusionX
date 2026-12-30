#[allow(unused_imports)]
use super::{extract_actions, sanitize_json_escapes};

#[cfg(test)]
mod tests {
    use super::extract_actions;
    use crate::agent_protocol::AgentAction;

    fn extract_single(json: &str) -> AgentAction {
        let actions = extract_actions(json).expect("extract_actions should succeed");
        assert_eq!(actions.len(), 1, "expected exactly one action");
        actions.into_iter().next().unwrap()
    }

    #[test]
    fn extract_actions_salvages_missing_reasoning_key_and_trailing_reasoning() {
        let missing_key = r#"[{"type":"patch_function","path":"a.py","function_name":"f","new_body":"def f(): pass","Fix @ operator"}]"#;
        let a = extract_single(missing_key);
        assert!(matches!(a, AgentAction::PatchFunction { .. }));

        let trailing = r#"[{"type":"patch_function","path":"a.py","function_name":"f","new_body":"def f(): pass","Fix @"} ], "reasoning": "outer"}]"#;
        let b = extract_single(trailing);
        assert!(matches!(b, AgentAction::PatchFunction { .. }));
    }

    #[test]
    fn read_file_chunk_accepts_native_max_lines() {
        let action = extract_single(
            r#"[{"type":"read_file_chunk","path":"src/lib.rs","start_line":1,"max_lines":50,"reasoning":"native form"}]"#,
        );
        match action {
            AgentAction::ReadFileChunk {
                _thought_process: None,
                path,
                start_line,
                max_lines,
                ..
            } => {
                assert_eq!(path, "src/lib.rs");
                assert_eq!(start_line, 1);
                assert_eq!(max_lines, 50);
            }
            other => panic!("expected ReadFileChunk, got {:?}", other),
        }
    }

    #[test]
    fn read_file_chunk_normalizes_negative_max_lines_to_600() {
        let action = extract_single(
            r#"[{"type":"read_file_chunk","path":"src/lib.rs","start_line":601,"max_lines":-1,"reasoning":"to eof"}]"#,
        );
        match action {
            AgentAction::ReadFileChunk {
                _thought_process: None,
                path,
                start_line,
                max_lines,
                ..
            } => {
                assert_eq!(path, "src/lib.rs");
                assert_eq!(start_line, 601);
                assert_eq!(max_lines, 600);
            }
            other => panic!("expected ReadFileChunk, got {:?}", other),
        }
    }

    #[test]
    fn read_file_chunk_normalizes_end_line_alias() {
        // The exact shape that caused the 2026-09-13 audit spin.
        // Inclusive end_line: 52..=100 => 49 lines.
        let action = extract_single(
            r#"[{"type":"read_file_chunk","path":"crates/runtime_core/src/cortical_loop.rs","start_line":52,"end_line":100,"reasoning":"model emitted inclusive range"}]"#,
        );
        match action {
            AgentAction::ReadFileChunk {
                _thought_process: None,
                path,
                start_line,
                max_lines,
                ..
            } => {
                assert!(path.ends_with("cortical_loop.rs"));
                assert_eq!(start_line, 52);
                assert_eq!(max_lines, 49, "end_line 100 inclusive - start 52 + 1");
            }
            other => panic!("expected ReadFileChunk, got {:?}", other),
        }
    }

    #[test]
    fn read_file_chunk_normalizes_filepath_alias() {
        // Regression for the observed model payload:
        // `filepath` must normalize to the native `path` field, while the
        // existing inclusive `end_line` normalization remains intact.
        let action = extract_single(
            r#"[{"type":"read_file_chunk","filepath":"crates/runtime_core/src/cortical_loop.rs","start_line":150,"end_line":200,"reasoning":"model emitted filepath alias"}]"#,
        );

        match action {
            AgentAction::ReadFileChunk {
                _thought_process: None,
                path,
                start_line,
                max_lines,
                ..
            } => {
                assert!(path.ends_with("cortical_loop.rs"));
                assert_eq!(start_line, 150);
                assert_eq!(max_lines, 51, "end_line 200 inclusive - start 150 + 1");
            }
            other => panic!("expected ReadFileChunk, got {:?}", other),
        }
    }

    #[test]
    fn read_file_chunk_single_line_range() {
        // start_line == end_line => max_lines == 1
        let action = extract_single(
            r#"[{"type":"read_file_chunk","path":"a.rs","start_line":7,"end_line":7,"reasoning":""}]"#,
        );
        match action {
            AgentAction::ReadFileChunk {
                _thought_process: None, start_line, max_lines, ..
            } => {
                assert_eq!(start_line, 7);
                assert_eq!(max_lines, 1);
            }
            other => panic!("expected ReadFileChunk, got {:?}", other),
        }
    }

    #[test]
    fn read_file_chunk_rejects_reversed_range() {
        // end_line < start_line: max_lines is not derived; serde fails on
        // missing max_lines and extract_actions returns Err. That is the
        // correct behavior -- a reversed range is a malformed proposal, and
        // the cortical loop's recovery path handles the fault.
        let result = extract_actions(
            r#"[{"type":"read_file_chunk","path":"a.rs","start_line":100,"end_line":50,"reasoning":""}]"#,
        );
        assert!(result.is_err(), "reversed range must not silently produce max_lines");
    }

    #[test]
    fn replace_lines_end_line_is_untouched() {
        // ReplaceLines legitimately uses start_line + end_line; the
        // read_file_chunk normalizer must not strip end_line from it.
        let action = extract_single(
            r#"[{"type":"replace_lines","path":"a.rs","start_line":10,"end_line":20,"replacement":"new body","reasoning":""}]"#,
        );
        match action {
            AgentAction::ReplaceLines { _thought_process: None, start_line, end_line, .. } => {
                assert_eq!(start_line, 10);
                assert_eq!(end_line, 20);
            }
            other => panic!("expected ReplaceLines, got {:?}", other),
        }
    }

    #[test]
    fn bare_outer_array_with_inner_fence_parses() {
        let payload = r##"[{"type":"write_file","path":"report.md","content":"```json\n[\n  {\n    \"type\": \"write_file\",\n    \"path\": \"report.md\",\n    \"content\": \"# Real Report Content\"\n  }\n]\n```","reasoning":"test"}]"##;
        let action = extract_single(payload);
        match action {
            AgentAction::WriteFile { _thought_process: None, path, content, .. } => {
                assert_eq!(path, "report.md");
                assert_eq!(content, "# Real Report Content");
            }
            other => panic!("expected WriteFile, got {:?}", other),
        }
    }

    #[test]
    fn bare_outer_object_with_nested_object_envelope_unwraps() {
        let payload = r###"{"type":"write_file","path":"summary.md","content":"{\"type\":\"write_file\",\"path\":\"summary.md\",\"content\":\"## Clean Architecture Summary\"}","reasoning":"test"}"###;
        let action = extract_single(payload);
        match action {
            AgentAction::WriteFile { _thought_process: None, path, content, .. } => {
                assert_eq!(path, "summary.md");
                assert_eq!(content, "## Clean Architecture Summary");
            }
            other => panic!("expected WriteFile, got {:?}", other),
        }
    }

    #[test]
    fn read_file_chunk_accepts_offset_and_limit() {
        let action = extract_single(
            r#"[{"type":"read_file_chunk","path":"src/lib.rs","offset":100,"limit":50,"reasoning":"pagination aliases"}]"#,
        );
        match action {
            AgentAction::ReadFileChunk {
                _thought_process: None,
                path,
                start_line,
                max_lines,
                ..
            } => {
                assert_eq!(path, "src/lib.rs");
                assert_eq!(start_line, 100);
                assert_eq!(max_lines, 50);
            }
            other => panic!("expected ReadFileChunk, got {:?}", other),
        }
    }

    #[test]
    fn replace_lines_accepts_new_content_alias() {
        let action = extract_single(
            r#"[{
                "type": "replace_lines",
                "path": "bins/ide_backend/src/main.rs",
                "start_line": 228,
                "end_line": 228,
                "new_content": "            return;",
                "reasoning": "graceful shutdown"
            }]"#,
        );
        match action {
            AgentAction::ReplaceLines { path, start_line, end_line, replacement, .. } => {
                assert_eq!(path, "bins/ide_backend/src/main.rs");
                assert_eq!(start_line, 228);
                assert_eq!(end_line, 228);
                assert_eq!(replacement, "            return;");
            }
            other => panic!("expected ReplaceLines, got {:?}", other),
        }
    }

    #[test]
    fn replace_lines_still_accepts_native_replacement() {
        let action = extract_single(
            r#"[{
                "type": "replace_lines",
                "path": "src/lib.rs",
                "start_line": 10,
                "end_line": 12,
                "replacement": "fn foo() {}",
                "reasoning": "native form"
            }]"#,
        );
        match action {
            AgentAction::ReplaceLines { replacement, .. } => {
                assert_eq!(replacement, "fn foo() {}");
            }
            other => panic!("expected ReplaceLines, got {:?}", other),
        }
    }

    #[test]
    fn replace_lines_accepts_content_alias() {
        let action = extract_single(
            r#"[{
                "type": "replace_lines",
                "path": "a.rs",
                "start_line": 1,
                "end_line": 1,
                "content": "// replaced",
                "reasoning": ""
            }]"#,
        );
        match action {
            AgentAction::ReplaceLines { replacement, .. } => {
                assert_eq!(replacement, "// replaced");
            }
            other => panic!("expected ReplaceLines, got {:?}", other),
        }
    }
}

#[cfg(test)]
mod react_shape_tests {
    use super::extract_actions;
    use crate::agent_protocol::AgentAction;

    #[test]
    fn action_input_nesting_is_hoisted() {
        let raw = r#"{"action": "read_file_chunk", "action_input": {"filepath": "a.rs", "start_line": 10, "max_lines": 50}, "reasoning": "next chunk"}"#;
        let acts = extract_actions(raw).expect("parses");
        assert_eq!(acts.len(), 1);
        assert!(matches!(acts[0], AgentAction::ReadFileChunk { .. }), "{:?}", acts);
    }

    #[test]
    fn halt_object_shapes_are_normalized() {
        let flat = r#"{"halt": true, "reasoning": "ROOT_CAUSE: a. TRACE: b. FIX: c."}"#;
        let acts = extract_actions(flat).expect("parses");
        assert!(matches!(acts.first(), Some(AgentAction::Halt { .. })), "{:?}", acts);

        let nested = r#"{"halt": {"reasoning": {"ROOT_CAUSE": "a", "TRACE": "b", "FIX": "c"}}}"#;
        let acts = extract_actions(nested).expect("parses");
        assert!(matches!(acts.first(), Some(AgentAction::Halt { .. })), "{:?}", acts);
    }
}

#[cfg(test)]
mod conversational_recovery_tests {
    use super::extract_actions;
    use crate::agent_protocol::AgentAction;

    #[test]
    fn recovers_json_array_prefixed_with_conversational_text() {
        let payload = r#"We need to continue audit. Need read remaining lines. Here is the action: [{"type":"read_file_chunk","path":"crates/runtime_core/src/cortical_loop.rs","start_line":1644,"max_lines":250,"reasoning":"continue audit"}]"#;
        let actions = extract_actions(payload)
            .expect("should extract embedded JSON array from conversational text");
        assert_eq!(actions.len(), 1);
        match &actions[0] {
            AgentAction::ReadFileChunk { path, start_line, max_lines, .. } => {
                assert!(path.ends_with("cortical_loop.rs"));
                assert_eq!(*start_line, 1644);
                assert_eq!(*max_lines, 250);
            }
            other => panic!("expected ReadFileChunk, got {:?}", other),
        }
    }

    #[test]
    fn bare_object_with_brackets_in_reasoning_parses() {
        let payload = r#"{"type": "halt", "reasoning": "Verified `[READ_OK]` and `[HALT_REJECTED]` handling across `verifier.rs`."}"#;
        let actions = extract_actions(payload).expect("bare JSON object with brackets must parse");
        assert_eq!(actions.len(), 1);
        assert!(matches!(actions[0], AgentAction::Halt { .. }), "{:?}", actions);
    }

    #[test]
    fn prefixed_object_with_brackets_in_reasoning_parses() {
        let payload = r#"Final action: {"type": "halt", "reasoning": "Checked `[CMD_OK]` and `[SEARCH_CODE_OK]` paths."}"#;
        let actions =
            extract_actions(payload).expect("prefixed JSON object with brackets must parse");
        assert_eq!(actions.len(), 1);
        assert!(matches!(actions[0], AgentAction::Halt { .. }), "{:?}", actions);
    }

    #[test]
    fn concatenated_objects_take_first_value() {
        let payload = r#"{"type": "read_file", "path": "a.rs", "reasoning": "x"}{"type": "read_file", "path": "b.rs", "reasoning": "y"}"#;
        let actions = extract_actions(payload).expect("first of concatenated objects must parse");
        assert_eq!(actions.len(), 1);
    }

    #[test]
    fn newline_separated_arrays_take_first_array() {
        let payload = "[{\"type\": \"read_file\", \"path\": \"a.rs\", \"reasoning\": \"x\"}]\n[{\"type\": \"read_file\", \"path\": \"b.rs\", \"reasoning\": \"y\"}]";
        let actions = extract_actions(payload).expect("first of concatenated arrays must parse");
        assert_eq!(actions.len(), 1);
    }

    #[test]
    fn long_halt_with_markers_and_escaped_newlines_parses() {
        let body = "Q1 `[HALT_REJECTED]` and `[DAG NODE COMPLETE]`.\\n".repeat(80);
        let payload = format!(r#"[{{"type": "halt", "reasoning": "{}"}}]"#, body);
        let actions = extract_actions(&payload).expect("long bracketed halt must parse");
        assert!(matches!(actions[0], AgentAction::Halt { .. }));
    }
}

#[cfg(test)]
mod envelope_unwrap_tests {
    use super::extract_actions;
    use crate::agent_protocol::AgentAction;

    #[test]
    fn unwraps_reasoning_actions_envelope() {
        let raw = r#"{"reasoning": "attempt 1", "actions": [{"type":"write_file","path":"a.md","content":"hi","reasoning":"r"}]}"#;
        let parsed = extract_actions(raw).expect("plan-then-execute envelope must unwrap");
        assert_eq!(parsed.len(), 1);
        match &parsed[0] {
            AgentAction::WriteFile { path, content, .. } => {
                assert_eq!(path, "a.md");
                assert_eq!(content, "hi");
            }
            other => panic!("expected WriteFile, got {:?}", other),
        }
    }

    #[test]
    fn unwraps_tool_args_envelope_and_aliases_filepath() {
        let raw = r#"{"tool": "read_file_chunk", "args": {"filepath": "src/x.rs", "start_line": 100, "max_lines": 200, "reasoning": "r"}}"#;
        let parsed = extract_actions(raw).expect("function-call envelope must unwrap");
        assert_eq!(parsed.len(), 1);
        match &parsed[0] {
            AgentAction::ReadFileChunk { path, start_line, max_lines, .. } => {
                assert_eq!(path, "src/x.rs", "filepath must be aliased to path");
                assert_eq!(*start_line, 100);
                assert_eq!(*max_lines, 200);
            }
            other => panic!("expected ReadFileChunk, got {:?}", other),
        }
    }

    #[test]
    fn bare_action_array_still_parses() {
        let raw = r#"[{"type":"read_file","path":"a.rs","reasoning":"r"}]"#;
        let parsed = extract_actions(raw).expect("bare array must be unaffected");
        assert_eq!(parsed.len(), 1);
        assert!(matches!(parsed[0], AgentAction::ReadFile { .. }));
    }
}

#[cfg(test)]
mod tool_call_markup_tests {
    use super::extract_actions;
    use crate::agent_protocol::AgentAction;

    #[test]
    fn write_file_markup_keeps_multiline_python_intact() {
        let raw = "I will write it.\n<tool_call>write_file<arg_key>path</arg_key><arg_value>t/test_a.py</arg_value><arg_key>content</arg_key><arg_value>\"\"\"Doc.\"\"\"\nimport torch\n\n\ndef test_x():\n    assert True\n</arg_value><arg_key>reasoning</arg_key><arg_value>skeleton</arg_value></tool_call>";
        let acts = extract_actions(raw).expect("markup must parse");
        assert_eq!(acts.len(), 1);
        match &acts[0] {
            AgentAction::WriteFile { path, content, .. } => {
                assert_eq!(path, "t/test_a.py");
                assert!(content.contains("def test_x():"), "{content:?}");
            }
            other => panic!("unexpected action: {other:?}"),
        }
    }

    #[test]
    fn read_file_chunk_markup_coerces_numbers() {
        let raw = "<tool_call>read_file_chunk<arg_key>path</arg_key><arg_value>a.py</arg_value><arg_key>start_line</arg_key><arg_value>10</arg_value><arg_key>max_lines</arg_key><arg_value>50</arg_value></tool_call>";
        let acts = extract_actions(raw).expect("markup must parse");
        match &acts[0] {
            AgentAction::ReadFileChunk { path, start_line, max_lines, .. } => {
                assert_eq!(path, "a.py");
                assert_eq!((*start_line, *max_lines), (10, 50));
            }
            other => panic!("unexpected action: {other:?}"),
        }
    }
}
