//! Which lines of a Rust source file are test code.
//!
//! A test module is `#[cfg(test)]` followed by `mod name { ... }`. A file can hold several (a small one
//! near its top, the big one at its end), so "everything after the first `#[cfg(test)]`" calls product code
//! test code: found on this repository, where `crates/agentgw/src/lib.rs` has a three-line test module at
//! line 240 and its handlers after it. A region is the module only.

/// The line ranges (1-based, inclusive) of the `#[cfg(test)] mod ... { }` modules of `content`. A module
/// ends at the first later line that is the closing brace at the module's own indentation (how rustfmt writes
/// it); one with no such line runs to the end of the file; `mod name;` (declared in another file) is the
/// attribute and that line only.
pub fn rust_test_regions(content: &str) -> Vec<(usize, usize)> {
    let lines: Vec<&str> = content.lines().collect();
    let mut regions = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index];
        if !line.trim_start().starts_with("#[cfg(test)]") {
            index += 1;
            continue;
        }
        let indent = line.len() - line.trim_start().len();
        // The item the attribute belongs to: the next line that is not another attribute.
        let mut item = index + 1;
        while item < lines.len() && lines[item].trim_start().starts_with("#[") {
            item += 1;
        }
        let Some(declaration) = lines.get(item).map(|l| l.trim_start()) else { break };
        if !(declaration.starts_with("mod ") || declaration.starts_with("pub mod ") || declaration.starts_with("pub(crate) mod ")) {
            index += 1;
            continue;
        }
        if declaration.trim_end().ends_with(';') {
            regions.push((index + 1, item + 1));
            index = item + 1;
            continue;
        }
        let closing = format!("{}}}", " ".repeat(indent));
        let end = (item + 1..lines.len()).find(|&later| lines[later].trim_end() == closing).unwrap_or(lines.len() - 1);
        regions.push((index + 1, end + 1));
        index = end + 1;
    }
    regions
}

/// Whether `line` (1-based) is inside one of `regions`.
pub fn in_regions(regions: &[(usize, usize)], line: usize) -> bool {
    regions.iter().any(|(start, end)| *start <= line && line <= *end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_test_module_is_the_module_not_the_rest_of_the_file() {
        let source = "fn product_a() {}\n\n#[cfg(test)]\nmod early_tests {\n    use super::*;\n    #[test]\n    fn a() {}\n}\n\nfn product_b() {}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn b() {}\n}\n";
        assert_eq!(rust_test_regions(source), [(3, 8), (12, 16)]);
        assert!(!in_regions(&rust_test_regions(source), 10), "the product code between two test modules is not test code");
        assert!(in_regions(&rust_test_regions(source), 7));
    }

    #[test]
    fn nested_attributes_declarations_without_a_body_and_unterminated_modules() {
        let with_attrs = "#[cfg(test)]\n#[allow(clippy::unwrap_used)]\nmod tests {\n    fn x() {\n        let y = 1;\n    }\n}\nfn after() {}\n";
        assert_eq!(rust_test_regions(with_attrs), [(1, 7)], "the inner function's own brace does not end the module");
        assert_eq!(rust_test_regions("#[cfg(test)]\nmod fixtures;\nfn after() {}\n"), [(1, 2)], "a module in another file is its declaration only");
        assert_eq!(rust_test_regions("fn a() {}\n#[cfg(test)]\nmod tests {\n    fn x() {}\n"), [(2, 4)], "no closing brace: to the end of the file");
        assert_eq!(rust_test_regions("#[cfg(test)]\nuse std::io;\nfn product() {}\n"), Vec::<(usize, usize)>::new(), "a test-only import is not a module");
        assert!(rust_test_regions("fn nothing_to_see() {}\n").is_empty());
    }

    #[test]
    fn an_indented_module_ends_at_its_own_indentation() {
        let source = "mod outer {\n    #[cfg(test)]\n    mod inner_tests {\n        fn x() {}\n    }\n    fn product() {}\n}\n";
        assert_eq!(rust_test_regions(source), [(2, 5)]);
    }
}
