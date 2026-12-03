//! Ranking of a search over code by words (`search_code`): the deterministic half, with no I/O.
//!
//! A semantic index reads the first 512 tokens of a file and a symbol index has to be built, so a
//! description of code ("publish the explorer's answer") reaches neither a 700 KB source file nor
//! a function deep inside one. This ranks the files of a tree by the words of the query instead:
//! a line that holds several of the words beats many lines that hold one, a definition beats a
//! use, test code is discounted, and the answer is the best lines with their line numbers, ready
//! for a ranged read. Words match in snake case, whatever the text's own case: the word
//! `publish_explore_result` finds `PublishExploreResultParams`, `publishExploreResult` and
//! `publish-explore-result`, and a plain word is looked for by its stem (`explorer` finds `explore_result`).

/// Most words one query is reduced to.
pub const MAX_QUERY_WORDS: usize = 6;
/// Lines kept for one file.
pub const MAX_LINES_PER_FILE: usize = 5;
/// A line of a hit is cut to this many characters.
pub const LINE_MAX_CHARS: usize = 200;

/// Words too common in a description of code to say anything.
const STOP_WORDS: &[&str] = &["the", "and", "for", "with", "that", "this", "from", "into", "not", "are", "was", "where", "which", "when", "how", "what", "all", "any", "its"];

/// The words of a query that are worth looking for: lowercase, at least 3 characters, no stop words,
/// each once, at most [`MAX_QUERY_WORDS`] (the longest first, since a long word is the more specific).
pub fn query_words(query: &str) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    for raw in query.split(|c: char| !(c.is_alphanumeric() || c == '_')) {
        let word = raw.trim_matches('_').to_lowercase();
        if word.chars().count() >= 3 && !STOP_WORDS.contains(&word.as_str()) && !words.contains(&word) {
            words.push(word);
        }
    }
    words.sort_by_key(|word| std::cmp::Reverse(word.chars().count()));
    words.truncate(MAX_QUERY_WORDS);
    words
}

/// The form words are compared in: snake case, so `PublishExploreResult`, `publishExploreResult` and
/// `publish-explore-result` all become `publish_explore_result`.
fn snake_form(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    let mut previous: Option<char> = None;
    for c in text.chars() {
        if c == '-' {
            out.push('_');
        } else {
            if c.is_uppercase() && previous.is_some_and(|p| p.is_lowercase() || p.is_ascii_digit()) {
                out.push('_');
            }
            out.extend(c.to_lowercase());
        }
        previous = Some(c);
    }
    out
}

/// The stem of a plain English word, so `explorer` finds `explore`, `explored` and `exploration`, and
/// `answers` finds `answer`. Only a word with no `_` in it, and only when four letters stay: an
/// identifier a person typed is looked for as it is.
fn stem(form: &str) -> String {
    if form.contains('_') || !form.is_ascii() {
        return form.to_owned();
    }
    for suffix in ["ing", "ers", "ed", "es", "er", "s"] {
        if let Some(rest) = form.strip_suffix(suffix)
            && rest.len() >= 4
        {
            return rest.to_owned();
        }
    }
    form.to_owned()
}

/// The words of a query prepared for matching many files.
#[derive(Debug, Clone)]
pub struct RankTerms {
    words: Vec<String>,
    forms: Vec<String>,
}

impl RankTerms {
    pub fn new(words: &[String]) -> Self {
        Self { words: words.to_vec(), forms: words.iter().map(|word| stem(&snake_form(word))).collect() }
    }

    pub fn is_empty(&self) -> bool {
        self.forms.is_empty()
    }

    pub fn words(&self) -> &[String] {
        &self.words
    }

    /// The words the text holds, as a bit mask (bit `i` is the word `i`).
    fn mask_of(&self, text: &str) -> u32 {
        let form = snake_form(text);
        self.forms.iter().enumerate().filter(|(_, word)| form.contains(word.as_str())).fold(0, |mask, (index, _)| mask | (1 << index))
    }

    #[cfg(test)]
    fn count_in(&self, text: &str) -> usize {
        self.mask_of(text).count_ones() as usize
    }
}

/// One matching line of a file.
#[derive(Debug, Clone, PartialEq)]
pub struct SearchLine {
    /// 1-based, so it can go straight into a ranged read.
    pub line: usize,
    pub text: String,
    /// How many distinct words of the query the line holds.
    pub words: usize,
}

/// One ranked file.
#[derive(Debug, Clone, PartialEq)]
pub struct FileMatch {
    pub path: String,
    pub score: f64,
    /// Best first.
    pub lines: Vec<SearchLine>,
}

const DEFINITION_STARTS: &[&str] = &[
    "fn ", "pub fn ", "async fn ", "pub async fn ", "pub(crate) fn ", "pub(crate) async fn ", "struct ", "pub struct ", "pub(crate) struct ", "enum ", "pub enum ", "trait ", "pub trait ",
    "impl ", "type ", "pub type ", "const ", "pub const ", "static ", "mod ", "pub mod ", "def ", "class ", "function ", "export function ", "export async function ", "export const ",
    "export class ", "export interface ", "export type ", "interface ", "func ", "async function ",
];

fn is_definition(line: &str) -> bool {
    let line = line.trim_start();
    DEFINITION_STARTS.iter().any(|start| line.starts_with(start))
}

/// A file that is test code by its name.
fn is_test_path(path: &str) -> bool {
    path.split('/').any(|part| part == "tests" || part == "__tests__" || part == "e2e") || path.contains("_test.") || path.contains(".test.") || path.contains(".spec.")
}

/// Prose about code (documents, evidence, notes) names the same things the code does, and in this repository
/// it outnumbers the code; it is found, but behind the code.
fn is_document_path(path: &str) -> bool {
    let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    matches!(ext.as_str(), "md" | "markdown" | "txt" | "rst" | "adoc")
}

/// Share of a line's weight kept in a document.
const DOCUMENT_WEIGHT: f64 = 0.4;
/// Share of a line's weight kept in test code: the test of a function names it too, and must not outrank it.
const TEST_CODE_WEIGHT: f64 = 0.25;
/// A definition of a name is worth more than a use of it.
const DEFINITION_WEIGHT: f64 = 3.0;
/// The lines of a file after its best one count for this share: a file is where its best line is, and
/// many weak lines do not make it more so.
const FURTHER_LINES_WEIGHT: f64 = 0.3;
/// Per unit of weight of a word of the query that the path itself holds.
const PATH_WORD_BONUS: f64 = 2.0;
/// Lines kept per file while scanning, before the words are weighed (the best by words held, then the first).
const SCANNED_LINES_PER_FILE: usize = 60;

struct ScannedLine {
    line: usize,
    text: String,
    mask: u32,
    /// Definition and test-code factors of the line's weight, known without the corpus.
    factor: f64,
}

struct ScannedFile {
    path: String,
    path_mask: u32,
    lines: Vec<ScannedLine>,
}

/// A search over many files: each is scanned for the words of the query, then the words are weighed by how
/// rare they turned out to be in everything scanned (a word on a hundred thousand lines says little, a word on
/// a dozen says a lot), and the files are ranked.
pub struct Scan {
    terms: RankTerms,
    files: Vec<ScannedFile>,
    /// Lines scanned, and per word the lines that hold it.
    lines_scanned: usize,
    lines_with: Vec<usize>,
}

impl Scan {
    pub fn new(terms: RankTerms) -> Self {
        let lines_with = vec![0; terms.forms.len()];
        Self { terms, files: Vec::new(), lines_scanned: 0, lines_with }
    }

    /// Scans one file.
    pub fn add(&mut self, path: &str, content: &str) {
        if self.terms.is_empty() {
            return;
        }
        let test_file = is_test_path(path);
        let document = is_document_path(path);
        let regions = common::test_regions::rust_test_regions(content);
        let mut kept: Vec<ScannedLine> = Vec::new();
        for (index, line) in content.lines().enumerate() {
            self.lines_scanned += 1;
            let in_test_module = !regions.is_empty() && common::test_regions::in_regions(&regions, index + 1);
            let mask = self.terms.mask_of(line);
            if mask == 0 {
                continue;
            }
            for (word, with) in self.lines_with.iter_mut().enumerate() {
                if mask & (1 << word) != 0 {
                    *with += 1;
                }
            }
            let mut factor = 1.0;
            if is_definition(line) {
                factor *= DEFINITION_WEIGHT;
            }
            if test_file || in_test_module {
                factor *= TEST_CODE_WEIGHT;
            }
            if document {
                factor *= DOCUMENT_WEIGHT;
            }
            kept.push(ScannedLine { line: index + 1, text: line.trim().chars().take(LINE_MAX_CHARS).collect(), mask, factor });
        }
        if kept.is_empty() {
            return;
        }
        // Bounded by the words held, so a file of a million lines costs what a file of sixty does.
        if kept.len() > SCANNED_LINES_PER_FILE {
            kept.sort_by(|a, b| b.mask.count_ones().cmp(&a.mask.count_ones()).then(b.factor.total_cmp(&a.factor)).then(a.line.cmp(&b.line)));
            kept.truncate(SCANNED_LINES_PER_FILE);
        }
        self.files.push(ScannedFile { path: path.to_owned(), path_mask: self.terms.mask_of(path), lines: kept });
    }

    /// The weight of each word: `ln(1 + lines scanned / (1 + lines holding it))`.
    fn weights(&self) -> Vec<f64> {
        self.lines_with.iter().map(|with| (1.0 + self.lines_scanned as f64 / (1.0 + *with as f64)).ln()).collect()
    }

    /// Files best first, and how many held a word at all. The path breaks a tie, so the same query always
    /// gives the same answer.
    pub fn finish(self, max_files: usize) -> (Vec<FileMatch>, usize) {
        let weights = self.weights();
        let weigh = |mask: u32| -> f64 { weights.iter().enumerate().filter(|(word, _)| mask & (1 << word) != 0).map(|(_, weight)| weight).sum() };
        let matched = self.files.len();
        let mut ranked: Vec<FileMatch> = self
            .files
            .into_iter()
            .map(|file| {
                let mut lines: Vec<(f64, ScannedLine)> = file.lines.into_iter().map(|line| (weigh(line.mask).powi(2) * line.factor, line)).collect();
                lines.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.line.cmp(&b.1.line)));
                lines.truncate(MAX_LINES_PER_FILE);
                let score = lines[0].0 + FURTHER_LINES_WEIGHT * lines[1..].iter().map(|(weight, _)| weight).sum::<f64>() + PATH_WORD_BONUS * weigh(file.path_mask);
                FileMatch {
                    path: file.path,
                    score,
                    lines: lines.into_iter().map(|(_, line)| SearchLine { line: line.line, text: line.text, words: line.mask.count_ones() as usize }).collect(),
                }
            })
            .collect();
        ranked.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.path.cmp(&b.path)));
        ranked.truncate(max_files);
        (ranked, matched)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn terms(query: &str) -> RankTerms {
        RankTerms::new(&query_words(query))
    }

    /// Ranks `files` for `query` together, as the tree walk does.
    fn rank(query: &str, files: &[(&str, String)]) -> Vec<FileMatch> {
        let mut scan = Scan::new(terms(query));
        for (path, content) in files {
            scan.add(path, content);
        }
        scan.finish(50).0
    }

    #[test]
    fn a_query_is_reduced_to_its_specific_words() {
        assert_eq!(query_words("Where is the publish_explore_result handler"), ["publish_explore_result", "handler"]);
        assert_eq!(query_words("a b to"), Vec::<String>::new(), "words under three characters say nothing");
        assert_eq!(query_words("model model MODEL"), ["model"], "each word once, case folded");
        assert_eq!(query_words("публикация ответа explorer"), ["публикация", "explorer", "ответа"], "other languages are words too, the longest first");
        assert_eq!(query_words("aaa bbb ccc ddd eee fff ggg hhh").len(), MAX_QUERY_WORDS);
    }

    #[test]
    fn words_match_across_snake_camel_and_kebab_case() {
        let t = terms("publish_explore_result");
        assert_eq!(t.count_in("pub struct PublishExploreResultParams {"), 1);
        assert_eq!(t.count_in("async fn publish_explore_result("), 1);
        assert_eq!(t.count_in("const publishExploreResult = 1"), 1);
        assert_eq!(t.count_in("publish-explore-result"), 1);
        assert_eq!(t.count_in("fn publish_explore("), 0, "a part of the word is not the word");
        assert_eq!(terms("explorer").count_in("fn explore_result()"), 1, "a plain word is looked for by its stem");
        assert_eq!(terms("explorer").count_in("fn exploration()"), 1);
        assert_eq!(terms("publish_explore").count_in("fn publish_explorer()"), 1, "a typed identifier is looked for as it is, so this is its own prefix");
        assert_eq!(terms("explore_result").count_in("fn exploreresult()"), 0, "words are not run together across an underscore");
        assert_eq!(terms("pubs").count_in("fn pubs()"), 1, "a short word keeps its letters");
        assert_eq!(terms("model_id").count_in("let modelId = ModelID;"), 1, "an acronym keeps its letters together");
        assert_eq!(super::stem("events"), "event");
        assert_eq!(super::stem("publishing"), "publish");
    }

    /// The case that sent a live run astray: the wanted definition shares words with many test names and uses.
    /// A toy tree would pass any scoring; this one has the shape of the real repository.
    #[test]
    fn a_definition_outranks_the_tests_and_the_uses_that_share_its_words() {
        let handler = "use x;\n\nimpl Gateway {\n    #[tool(name = \"publish_explore_result\")]\n    async fn publish_explore_result(&self, params: P) -> R {\n        let model_id = run.model_id;\n    }\n}\n";
        let mut tests = String::from("#[cfg(test)]\nmod tests {\n");
        for n in 0..30 {
            tests.push_str(&format!("    #[tokio::test]\n    async fn publish_explore_result_case_{n}() {{ publish_explore_result(); model_id; explorer; }}\n"));
        }
        tests.push_str("}\n");
        let controller = "async fn publish_explore(&mut self, answer: &str) {\n    self.emit(ExploreAnswer { answer });\n}\n";
        let docs = "# Explorer\nThe explorer publishes an answer and its model_id.\n";
        let files = rank(
            "explorer publish result model_id",
            &[
                ("crates/gw/src/lib.rs", format!("{handler}{tests}")),
                ("apps/controller/src/explore.rs", controller.to_owned()),
                ("docs/explorer.md", docs.to_owned()),
                ("apps/server/tests/publish.rs", "fn publish_explore_result_test() { explorer; model_id; }\n".to_owned()),
            ],
        );

        assert_eq!(files[0].path, "crates/gw/src/lib.rs", "{files:#?}");
        let best = &files[0].lines[0];
        assert_eq!((best.line, best.words), (5, 3), "the definition line, 1-based, not a test of it: {best:?}");
        assert!(files[0].lines.len() <= MAX_LINES_PER_FILE);
        let same_code = "fn publish_explore_result_test() { explorer; model_id; }\n".to_owned();
        let as_test = rank("explorer publish result model_id", &[("apps/server/tests/publish.rs", same_code.clone())])[0].score;
        let as_source = rank("explorer publish result model_id", &[("apps/server/src/publish.rs", same_code)])[0].score;
        assert!(as_test < as_source, "the same lines weigh less in a file of tests: {as_test} vs {as_source}");
    }

    /// A word on a hundred lines says little, a word on one says a lot: with the same two words matched, the
    /// file holding the rare one is the better answer.
    #[test]
    fn a_rare_word_outweighs_a_common_one() {
        let common: String = (0..200).map(|n| format!("let event{n} = event;\n")).collect();
        let files = rank(
            "event zebra",
            &[
                ("a_events.rs", common),
                ("b_zebra.rs", "let stripes = zebra;\n".to_owned()),
                ("c_event.rs", "let one = event;\n".to_owned()),
            ],
        );
        let order: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(order[0], "b_zebra.rs", "the file with the rare word first: {files:#?}");
        assert!(order.iter().position(|p| *p == "c_event.rs") < order.iter().position(|p| *p == "a_events.rs") || files[0].score > files[2].score);
    }

    /// A small test module near the top of a long file made everything after it count as test code (found on
    /// this repository: `crates/agentgw/src/lib.rs` has one at line 240 and its handlers after it).
    #[test]
    fn product_code_after_an_early_test_module_is_not_discounted() {
        let mut source = String::from("#[cfg(test)]\nmod early_tests {\n    fn explorer_case() {}\n}\n\n");
        source.push_str("async fn explorer_handler() {}\n");
        let files = rank("explorer", &[("src/lib.rs", source.clone()), ("src/other.rs", "async fn explorer_handler() {}\n".to_owned())]);
        let lib = files.iter().find(|f| f.path == "src/lib.rs").unwrap();
        let other = files.iter().find(|f| f.path == "src/other.rs").unwrap();
        assert_eq!(lib.lines[0].line, 6, "the handler, not the test");
        assert!(lib.score >= other.score, "the handler after an early test module weighs what it weighs elsewhere: {} vs {}", lib.score, other.score);
    }

    /// Prose that names the code ranks behind the code, whichever of them holds the words.
    #[test]
    fn a_document_ranks_behind_the_code_that_holds_the_same_words() {
        let line = "explorer publish answer\n".to_owned();
        let files = rank("explorer publish answer", &[("docs/notes.md", line.clone()), ("src/lib.rs", line)]);
        assert_eq!(files[0].path, "src/lib.rs", "{files:#?}");
        assert!(files[1].score < files[0].score);
    }

    #[test]
    fn a_long_file_is_not_favoured_for_being_long() {
        let long: String = (0..5000).map(|n| format!("let x{n} = explorer;\n")).collect();
        let files = rank("explorer", &[("big.rs", long), ("small.rs", "pub struct Explorer;\n".to_owned())]);
        assert_eq!(files[0].path, "small.rs", "one definition beats five thousand uses: {files:#?}");
        let big = files.iter().find(|f| f.path == "big.rs").unwrap();
        assert_eq!(big.lines.len(), MAX_LINES_PER_FILE);
    }

    #[test]
    fn nothing_matching_is_no_result_and_the_same_query_orders_the_same_way() {
        assert!(rank("explorer", &[("a.rs", "fn nothing() {}\n".to_owned())]).is_empty());
        assert!(rank("a b", &[("a.rs", "fn explorer() {}\n".to_owned())]).is_empty(), "a query with no usable word finds nothing");
        let one = rank("explorer", &[("b.rs", "fn explorer() {}\n".to_owned()), ("a.rs", "fn explorer() {}\n".to_owned())]);
        assert_eq!(one.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["a.rs", "b.rs"], "equal scores order by path");
        let long_line = format!("fn explorer() {{ {} }}", "x".repeat(500));
        assert_eq!(rank("explorer", &[("a.rs", long_line)])[0].lines[0].text.chars().count(), LINE_MAX_CHARS);
        let mut scan = Scan::new(terms("explorer"));
        scan.add("a.rs", "fn explorer() {}\nfn explorer2() {}\n");
        scan.add("b.rs", "fn explorer() {}\n");
        assert_eq!(scan.finish(1).1, 2, "the count of files that matched is not cut to the answer's size");
    }
}
