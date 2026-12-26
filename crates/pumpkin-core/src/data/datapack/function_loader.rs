use std::collections::HashMap;
use std::fs;
use std::path::Path;

use tracing::warn;

pub fn load_test_functions<S: std::hash::BuildHasher>(
    functions: &mut HashMap<String, Vec<String>, S>,
) -> usize {
    let before = functions.len();
    for &id in pumpkin_data::test_function::all_test_function_names() {
        if let Some(content) = pumpkin_data::test_function::get_test_function_source(id) {
            match parse_function_content(content) {
                Ok(commands) => {
                    functions.insert(id.to_owned(), commands);
                }
                Err(err) => {
                    warn!("Skipping embedded test function {id}: {err}");
                }
            }
        }
    }
    functions.len() - before
}

const MAX_COMMAND_LENGTH: usize = 2_000_000;

pub(super) fn parse_function_content(content: &str) -> Result<Vec<String>, String> {
    let mut commands = Vec::new();
    let mut pending = String::new();
    let mut pending_utf16_len: usize = 0;
    let mut joining = false;
    for raw in content.lines() {
        // Java's String.trim() removes only chars <= U+0020, unlike Rust's Unicode trim().
        let line = raw.trim_matches(|c: char| c <= '\u{20}');
        // Strip a leading slash only from the first physical line of a logical command.
        let chunk = if joining {
            line
        } else {
            line.strip_prefix('/').unwrap_or(line)
        };
        pending.push_str(chunk);
        pending_utf16_len += chunk.encode_utf16().count();
        // Vanilla checks the accumulated length after each append. For a continuation on the
        // first physical line, vanilla checks only after removing that trailing backslash and
        // appending the next trimmed line, so a 2,000,000-unit line followed by `\` and an empty
        // line is accepted. Defer only that initial case.
        if pending_utf16_len > MAX_COMMAND_LENGTH && (joining || !pending.ends_with('\\')) {
            return Err(format!(
                "Command too long: {pending_utf16_len} > {MAX_COMMAND_LENGTH}"
            ));
        }
        // Vanilla tests the whole accumulated line, not just the current physical line.
        if pending.ends_with('\\') {
            pending.pop();
            pending_utf16_len -= 1;
            joining = true;
        } else {
            let command = std::mem::take(&mut pending);
            pending_utf16_len = 0;
            joining = false;
            // Join continuation lines before deciding whether the logical line is a comment.
            // Vanilla does this after joining, so `# ... \\` followed by `say hi` becomes a
            // single commented-out logical line, while `say hi \\` followed by `#foo` stays a
            // command. Skipping comments earlier would split these cases incorrectly.
            if command.is_empty() || command.starts_with('#') {
                continue;
            }
            commands.push(command);
        }
    }
    if joining {
        return Err("Line continuation at end of file".to_string());
    }
    Ok(commands)
}

pub fn load_functions_from_dir<S: std::hash::BuildHasher>(
    namespace: &str,
    function_dir: &Path,
    functions: &mut HashMap<String, Vec<String>, S>,
) -> usize {
    if !function_dir.is_dir() {
        return 0;
    }
    load_functions_recursive(namespace, function_dir, function_dir, functions)
}

fn load_functions_recursive<S: std::hash::BuildHasher>(
    namespace: &str,
    base_dir: &Path,
    current_dir: &Path,
    functions: &mut HashMap<String, Vec<String>, S>,
) -> usize {
    let Ok(entries) = fs::read_dir(current_dir) else {
        return 0;
    };
    let mut loaded = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            loaded += load_functions_recursive(namespace, base_dir, &path, functions);
        } else if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("mcfunction"))
            && let Ok(rel_path) = path.strip_prefix(base_dir)
        {
            let mut stem_path = rel_path.to_string_lossy().to_string();
            if let Some(s) = stem_path.strip_suffix(".mcfunction") {
                stem_path = s.to_string();
            }
            // Convert Windows backslashes to forward slashes if any
            let stem_path = stem_path.replace('\\', "/");
            let function_id = format!("{namespace}:{stem_path}");
            if let Ok(content) = fs::read_to_string(&path) {
                match parse_function_content(&content) {
                    Ok(commands) => {
                        functions.insert(function_id, commands);
                        loaded += 1;
                    }
                    Err(err) => {
                        // Vanilla resolves the highest-priority resource before parsing, so a
                        // malformed override must not leave the lower-priority function usable.
                        functions.remove(&function_id);
                        warn!(
                            "Skipping function {function_id} ({}): {err}",
                            path.display()
                        );
                    }
                }
            }
        }
    }
    loaded
}

pub fn load_function_tags_from_dir<S: std::hash::BuildHasher>(
    namespace: &str,
    tags_dir: &Path,
    function_tags: &mut HashMap<String, Vec<String>, S>,
) {
    let function_tags_dir = tags_dir.join("function");
    let function_tags_dir_plural = tags_dir.join("functions");
    for dir in [&function_tags_dir, &function_tags_dir_plural] {
        if dir.is_dir() {
            load_tags_recursive(namespace, dir, dir, function_tags);
        }
    }
}

fn load_tags_recursive<S: std::hash::BuildHasher>(
    namespace: &str,
    base_dir: &Path,
    current_dir: &Path,
    tags: &mut HashMap<String, Vec<String>, S>,
) {
    let Ok(entries) = fs::read_dir(current_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            load_tags_recursive(namespace, base_dir, &path, tags);
        } else if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
            && let Ok(rel_path) = path.strip_prefix(base_dir)
        {
            let mut stem_path = rel_path.to_string_lossy().to_string();
            if let Some(s) = stem_path.strip_suffix(".json") {
                stem_path = s.to_string();
            }
            let stem_path = stem_path.replace('\\', "/");
            let tag_id = format!("{namespace}:{stem_path}");
            if let Ok(content) = super::read_json_file(&path)
                && let Ok(val) = serde_json::from_str::<serde_json::Value>(&content)
                && let Some(values_arr) = val.get("values").and_then(serde_json::Value::as_array)
            {
                let list: Vec<String> = values_arr
                    .iter()
                    .filter_map(|v| v.as_str().map(ToString::to_string))
                    .collect();
                tags.entry(tag_id).or_default().extend(list);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn parse_mcfunction_content() {
        let content = "# This is a comment\nsay Hello world\n/give @p diamond 1\n\n# Another comment\ngive @p stick 5\n";
        let lines = super::parse_function_content(content).unwrap();

        assert_eq!(
            lines,
            vec![
                "say Hello world".to_string(),
                "give @p diamond 1".to_string(),
                "give @p stick 5".to_string()
            ]
        );
    }

    #[test]
    fn parse_mcfunction_line_continuation() {
        let content = "say one \\\n  two\nsay three\n";
        let lines = super::parse_function_content(content).unwrap();

        assert_eq!(
            lines,
            vec!["say one two".to_string(), "say three".to_string()]
        );
    }

    #[test]
    fn parse_mcfunction_line_continuation_at_eof_errors() {
        let content = "say before\nsay unfinished\\\n";
        let err = super::parse_function_content(content).unwrap_err();
        assert_eq!(err, "Line continuation at end of file");
    }

    #[test]
    fn parse_mcfunction_line_continuation_at_eof_without_newline_errors() {
        let content = "say unfinished\\";
        let err = super::parse_function_content(content).unwrap_err();
        assert_eq!(err, "Line continuation at end of file");
    }

    #[test]
    fn parse_mcfunction_comment_continuation_hides_joined_line() {
        // Vanilla joins physical lines before checking for comments, so a continued comment
        // hides the whole logical line.
        let content = "# This is a comment \\\nsay hidden\nsay after\n";
        let lines = super::parse_function_content(content).unwrap();
        assert_eq!(lines, vec!["say after".to_string()]);
    }

    #[test]
    fn parse_mcfunction_continuation_into_comment_text() {
        let content = "say Hello \\\n#everyone\n";
        let lines = super::parse_function_content(content).unwrap();
        assert_eq!(lines, vec!["say Hello #everyone".to_string()]);
    }

    #[test]
    fn parse_mcfunction_command_length_limit_utf16() {
        let max = "a".repeat(super::MAX_COMMAND_LENGTH);
        let lines = super::parse_function_content(&max).unwrap();
        assert_eq!(lines, vec![max]);

        let too_long = "a".repeat(super::MAX_COMMAND_LENGTH + 1);
        let err = super::parse_function_content(&too_long).unwrap_err();
        assert!(err.contains("Command too long"));

        // A non-BMP char counts as 2 UTF-16 code units.
        let mut almost = "a".repeat(super::MAX_COMMAND_LENGTH - 1);
        almost.push('😀');
        let err = super::parse_function_content(&almost).unwrap_err();
        assert!(err.contains("Command too long"));
    }

    #[test]
    fn parse_mcfunction_command_length_limit_across_continuation() {
        let first = "a".repeat(super::MAX_COMMAND_LENGTH - 2);
        let content = format!("{first}\\\nbbb");
        let err = super::parse_function_content(&content).unwrap_err();
        assert!(err.contains("Command too long"));
    }

    #[test]
    fn parse_mcfunction_escaped_backslash_then_empty_line_keeps_joining() {
        // `a\\` + continuation leaves `a\` pending, which itself ends in a backslash.
        let content = "say a\\\\\n\nsay b\n";
        let lines = super::parse_function_content(content).unwrap();
        assert_eq!(lines, vec!["say asay b".to_string()]);
    }

    #[test]
    fn parse_mcfunction_length_checked_before_stripping_backslash() {
        let half = "a".repeat(1_000_000);
        let content = format!("{half}\\\n{half}\\\n\n");
        let err = super::parse_function_content(&content).unwrap_err();
        assert!(err.contains("Command too long"));
    }

    #[test]
    fn parse_mcfunction_initial_continued_line_defers_length_check() {
        // Vanilla rejects only after appending the next trimmed line, so a max-length first line
        // continued into an empty line is accepted once the backslash is removed.
        let max = "a".repeat(super::MAX_COMMAND_LENGTH);
        let content = format!("{max}\\\n\n");
        let lines = super::parse_function_content(&content).unwrap();
        assert_eq!(lines, vec![max]);
    }

    #[test]
    fn parse_mcfunction_trim_matches_java_whitespace() {
        // Java's String.trim() removes only chars <= U+0020, so NBSP must be preserved.
        let content = "say \u{00A0}hi\u{00A0}\n";
        let lines = super::parse_function_content(content).unwrap();
        assert_eq!(lines, vec!["say \u{00A0}hi\u{00A0}".to_string()]);
    }

    #[test]
    fn malformed_override_removes_existing_function() {
        let dir = std::env::temp_dir().join(format!("pumpkin_fn_override_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("f.mcfunction"), "say bad\\\n").unwrap();
        let mut functions: std::collections::HashMap<String, Vec<String>> =
            std::collections::HashMap::new();
        functions.insert("ns:f".to_string(), vec!["say old".to_string()]);
        super::load_functions_from_dir("ns", &dir, &mut functions);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!functions.contains_key("ns:f"));
    }
}
