//! Windows of source code for semantic search (`semantic_search_code`).
//!
//! A semantic index of whole files reads only a file's first 512 tokens, so the code deep inside a long
//! file was out of its reach. A file is cut into windows small enough for the model to read whole, each
//! carrying its path and line range in the text that is embedded, so a description of what code does
//! can land on the window that does it.

/// A window is cut at this many characters (a model reads about 512 tokens, and code is dense in tokens).
pub const CHUNK_MAX_CHARS: usize = 1600;
/// ...or at this many lines, whichever comes first.
pub const CHUNK_MAX_LINES: usize = 60;
/// Lines the next window repeats from the end of the previous one, so a definition cut across a boundary
/// is whole in one of them.
pub const CHUNK_OVERLAP_LINES: usize = 5;
/// A line is cut to this many characters (a minified or generated line must not fill a window alone).
pub const LINE_MAX_CHARS: usize = 240;
/// A window is cut at a boundary between items (a blank line, the start of a function or a type) once it
/// holds this many characters; before that it runs on.
const BREAK_AFTER_CHARS: usize = 700;
/// The longest preview of a window.
pub const PREVIEW_MAX_CHARS: usize = 160;

/// One window of a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeChunk {
    /// 1-based, inclusive.
    pub start_line: usize,
    pub end_line: usize,
    pub text: String,
    /// The window is test code (set by [`chunk_file`]).
    pub in_tests: bool,
}

/// Files whose windows are indexed: source code. Configuration and data (`json`, `yaml`, `toml`, lock files)
/// are left to the file-level index, where they were already.
pub fn is_code_path(path: &str) -> bool {
    let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    matches!(
        ext.as_str(),
        "rs" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "py" | "go" | "java" | "kt" | "kts" | "scala" | "c" | "h" | "cc" | "cpp" | "hpp" | "cs" | "rb" | "php" | "swift" | "sh" | "bash" | "sql" | "proto"
    )
}

/// Whether a window may begin at this line: after a blank line, or at the start of a top-level item.
fn is_boundary(previous: &str, line: &str) -> bool {
    if previous.trim().is_empty() {
        return true;
    }
    let indent = line.len() - line.trim_start().len();
    let text = line.trim_start();
    indent <= 4
        && ["fn ", "pub ", "async fn ", "struct ", "enum ", "trait ", "impl ", "mod ", "type ", "const ", "static ", "def ", "class ", "function ", "export ", "func ", "interface ", "#[", "@"]
            .iter()
            .any(|start| text.starts_with(start))
}

/// Cuts `content` into windows of at most [`CHUNK_MAX_CHARS`] characters and [`CHUNK_MAX_LINES`] lines,
/// preferring to cut between items, each overlapping the previous by [`CHUNK_OVERLAP_LINES`]. Every line
/// of the file is in at least one window; a window of blank lines only is left out.
pub fn chunk_source(content: &str) -> Vec<CodeChunk> {
    let lines: Vec<String> = content.lines().map(|line| line.chars().take(LINE_MAX_CHARS).collect()).collect();
    let mut chunks = Vec::new();
    let mut start = 0usize;
    while start < lines.len() {
        let mut end = start; // exclusive
        let mut chars = 0usize;
        while end < lines.len() && end - start < CHUNK_MAX_LINES && (end == start || chars + lines[end].len() + 1 <= CHUNK_MAX_CHARS) {
            chars += lines[end].len() + 1;
            end += 1;
        }
        // Not the last window: look for the last boundary once the window is big enough.
        if end < lines.len() {
            let mut size = 0usize;
            let mut cut = None;
            for index in start..end {
                size += lines[index].len() + 1;
                if index + 1 < end && size >= BREAK_AFTER_CHARS && is_boundary(&lines[index], &lines[index + 1]) {
                    cut = Some(index + 1);
                }
            }
            if let Some(cut) = cut {
                end = cut;
            }
        }
        let text = lines[start..end].join("\n");
        if !text.trim().is_empty() {
            chunks.push(CodeChunk { start_line: start + 1, end_line: end, text, in_tests: false });
        }
        if end >= lines.len() {
            break;
        }
        // The next window repeats the tail of this one, but always moves forward.
        start = end.saturating_sub(CHUNK_OVERLAP_LINES).max(start + 1);
    }
    chunks
}

/// A file that is test code by its name.
fn is_test_path(path: &str) -> bool {
    path.split('/').any(|part| part == "tests" || part == "__tests__" || part == "e2e") || path.contains("_test.") || path.contains(".test.") || path.contains(".spec.")
}

/// [`chunk_source`] for a named file, with each window marked as test code or not: every window of a test file,
/// and a window of any other file whose middle line is inside a `#[cfg(test)]` module (only that module: a
/// file may have a small one near its top and product code after it).
pub fn chunk_file(path: &str, content: &str) -> Vec<CodeChunk> {
    let test_file = is_test_path(path);
    let regions = common::test_regions::rust_test_regions(content);
    chunk_source(content)
        .into_iter()
        .map(|chunk| {
            let in_tests = test_file || common::test_regions::in_regions(&regions, (chunk.start_line + chunk.end_line) / 2);
            CodeChunk { in_tests, ..chunk }
        })
        .collect()
}

/// The text that is embedded for a window: the model reads the path and the lines, so a question about
/// a file or a place in it has something to match.
pub fn passage_text(path: &str, chunk: &CodeChunk) -> String {
    format!("passage: file {path} lines {}-{}\n{}", chunk.start_line, chunk.end_line, chunk.text)
}

/// The first line of a window that says something, for a list of results: one with at least twelve letters or
/// digits, not the `}` or `};` a window often starts with when it begins inside the previous item. A window of
/// nothing but such lines gets its first non-empty line.
pub fn preview(chunk: &CodeChunk) -> String {
    let says_something = |line: &&str| line.chars().filter(|c| c.is_alphanumeric()).count() >= 12;
    let line = chunk.text.lines().find(says_something).or_else(|| chunk.text.lines().find(|line| !line.trim().is_empty())).unwrap_or("");
    line.trim().chars().take(PREVIEW_MAX_CHARS).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn numbered(count: usize) -> String {
        (1..=count).map(|n| format!("let line_{n} = {n};\n")).collect()
    }

    #[test]
    fn every_line_is_in_some_window_and_windows_are_bounded() {
        let content = numbered(500);
        let chunks = chunk_source(&content);
        assert!(chunks.len() > 5);
        let mut covered = vec![false; 500];
        for chunk in &chunks {
            assert!(chunk.end_line - chunk.start_line < CHUNK_MAX_LINES, "{chunk:?}");
            assert!(chunk.text.len() <= CHUNK_MAX_CHARS, "{} chars", chunk.text.len());
            for line in chunk.start_line..=chunk.end_line {
                covered[line - 1] = true;
            }
            assert_eq!(chunk.text.lines().count(), chunk.end_line - chunk.start_line + 1, "the text is exactly the lines it names");
            assert!(chunk.text.starts_with(&format!("let line_{} =", chunk.start_line)), "the line numbers are 1-based and true: {chunk:?}");
        }
        assert!(covered.iter().all(|c| *c), "a line was left out");
    }

    #[test]
    fn windows_overlap_and_always_move_forward() {
        let chunks = chunk_source(&numbered(300));
        for pair in chunks.windows(2) {
            assert!(pair[1].start_line > pair[0].start_line, "no progress: {pair:?}");
            assert!(pair[1].start_line <= pair[0].end_line + 1, "a gap between windows: {pair:?}");
            assert_eq!(pair[0].end_line + 1 - pair[1].start_line, CHUNK_OVERLAP_LINES, "the overlap: {pair:?}");
        }
        // A file that is one line longer than the limit still ends in a window that holds its last line.
        assert_eq!(chunk_source(&numbered(61)).last().unwrap().end_line, 61);
    }

    /// A function that fits in a window is not split: the window ends between items when it can.
    #[test]
    fn a_window_ends_between_items_when_it_can() {
        let mut content = String::new();
        for n in 0..6 {
            content.push_str(&format!("/// Item {n}.\npub fn item_{n}() {{\n"));
            for body in 0..8 {
                content.push_str(&format!("    let value_{body} = compute_something_long_enough_{n}_{body}();\n"));
            }
            content.push_str("}\n\n");
        }
        let chunks = chunk_source(&content);
        assert!(chunks.len() >= 2);
        let next = content.lines().nth(chunks[1].start_line - 1 + CHUNK_OVERLAP_LINES).unwrap_or("");
        let first_end = content.lines().nth(chunks[0].end_line).unwrap_or("");
        assert!(first_end.is_empty() || first_end.starts_with("///") || first_end.starts_with("pub fn") || first_end.starts_with('}') || first_end.trim().is_empty(), "the window ended inside a function body: {first_end:?} / {next:?}");
        for chunk in &chunks[..chunks.len() - 1] {
            let after = content.lines().nth(chunk.end_line).unwrap_or("");
            assert!(!after.starts_with("    let value_"), "a window ended in the middle of a body: {chunk:?} then {after:?}");
        }
    }

    #[test]
    fn a_long_line_is_cut_and_blank_windows_and_empty_files_give_nothing() {
        let long = format!("let x = \"{}\";\n", "y".repeat(5_000));
        let chunks = chunk_source(&long);
        assert_eq!(chunks.len(), 1);
        assert!(chunks[0].text.chars().count() <= LINE_MAX_CHARS);
        assert!(chunk_source("").is_empty());
        assert!(chunk_source("\n\n\n   \n").is_empty(), "nothing to say is not a window");
        assert_eq!(chunk_source("a\r\nb\r\n").len(), 1, "CRLF is a line end");
        assert_eq!(chunk_source("fn a() {}").first().unwrap().end_line, 1, "no trailing newline needed");
    }

    #[test]
    fn the_embedded_text_carries_the_path_and_the_lines() {
        let chunk = CodeChunk { start_line: 10, end_line: 12, text: "fn login() {}".into(), in_tests: false };
        assert_eq!(passage_text("src/auth.rs", &chunk), "passage: file src/auth.rs lines 10-12\nfn login() {}");
        assert_eq!(preview(&CodeChunk { start_line: 1, end_line: 3, text: "\n\n   fn login() {}\nmore".into(), in_tests: false }), "fn login() {}");
        assert!(preview(&CodeChunk { start_line: 1, end_line: 1, text: "x".repeat(500), in_tests: false }).chars().count() <= PREVIEW_MAX_CHARS);
        let mid_item = CodeChunk { start_line: 5, end_line: 9, text: "    }\n};\n\n</ul>\n    .into_iter()\nasync fn publish_explore_result(&self) {}".into(), in_tests: false };
        assert_eq!(preview(&mid_item), "async fn publish_explore_result(&self) {}", "a window that starts inside the previous item is previewed by its first line with words");
        assert_eq!(preview(&CodeChunk { start_line: 1, end_line: 2, text: "}\n};\n".into(), in_tests: false }), "}", "nothing with words: the first non-empty line");
    }

    /// Test code is told from product code, so a search for the code that does something can leave it out: the
    /// tests of a function name the same things it does and used to fill the answer (probe on this repository).
    #[test]
    fn windows_of_test_code_are_marked() {
        let product: String = (1..=200).map(|n| format!("pub fn product_{n}() {{ let x = {n}; }}\n")).collect();
        let tests: String = (1..=200).map(|n| format!("    fn case_{n}() {{ assert_eq!({n}, {n}); }}\n")).collect();
        let source = format!("{product}#[cfg(test)]\nmod tests {{\n{tests}}}\n");
        // A small test module near the top must not turn the product code after it into test code.
        let early = format!("#[cfg(test)]\nmod early_tests {{\n    fn a() {{}}\n}}\n{product}");
        assert!(chunk_file("src/lib.rs", &early).iter().filter(|c| c.start_line > 10).all(|c| !c.in_tests), "product code after an early test module");
        let chunks = chunk_file("src/lib.rs", &source);
        let first_test_window = chunks.iter().position(|c| c.in_tests).expect("the tests at the end are marked");
        assert!(first_test_window > 0 && chunks[..first_test_window].iter().all(|c| !c.in_tests), "product code is not");
        assert!(chunks[first_test_window..].iter().all(|c| c.in_tests), "and everything after the first test marker is");
        let first = &chunks[first_test_window];
        assert!((first.start_line + first.end_line) / 2 >= 201, "a window is test code when its middle is in the test module: {first:?}");
        assert!(first_test_window == 0 || (chunks[first_test_window - 1].start_line + chunks[first_test_window - 1].end_line) / 2 < 201, "and product code when it is not");
        for path in ["crates/x/tests/it.rs", "web/src/App.test.tsx", "src/a_test.go", "web/e2e/login.spec.ts"] {
            assert!(chunk_file(path, &product).iter().all(|c| c.in_tests), "{path} is a test file");
        }
        assert!(chunk_file("src/lib.rs", &product).iter().all(|c| !c.in_tests));
    }

    #[test]
    fn only_source_code_is_chunked() {
        for path in ["a.rs", "web/src/App.tsx", "scripts/x.py", "db/changelogs/0001.sql", "main.GO"] {
            assert!(is_code_path(path), "{path}");
        }
        for path in ["Cargo.lock", "package.json", "config.yaml", "README.md", "logo.png", "Makefile", "noextension"] {
            assert!(!is_code_path(path), "{path}");
        }
    }
}
