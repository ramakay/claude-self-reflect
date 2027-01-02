//! AST-based code analysis for code-aware conversation enrichment.
//!
//! Uses ast-grep-core to parse code blocks found in conversations and extract
//! structural metadata: function names, struct/class definitions, imports, and patterns.
//! This enables queries like "find conversations where I modified dispatch_hook".

use std::collections::BTreeSet;

use ast_grep_core::matcher::KindMatcher;
use ast_grep_core::tree_sitter::LanguageExt;
use ast_grep_language::SupportLang;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Code context extracted from a conversation's code blocks.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CodeContext {
    /// Function/method names found or modified
    pub functions: BTreeSet<String>,
    /// Struct/class/interface names found or modified
    pub types: BTreeSet<String>,
    /// Import paths
    pub imports: BTreeSet<String>,
    /// Programming languages detected
    pub languages: BTreeSet<String>,
    /// Code patterns detected (e.g., "async_fn", "error_handling", "unsafe")
    pub patterns: BTreeSet<String>,
}

impl CodeContext {
    pub fn is_empty(&self) -> bool {
        self.functions.is_empty()
            && self.types.is_empty()
            && self.imports.is_empty()
            && self.languages.is_empty()
            && self.patterns.is_empty()
    }

    /// Format as searchable text for embedding.
    pub fn to_search_text(&self) -> String {
        let mut parts = Vec::new();

        if !self.functions.is_empty() {
            let fns: Vec<&str> = self.functions.iter().map(|s| s.as_str()).collect();
            parts.push(format!("FUNCTIONS: {}", fns.join(", ")));
        }
        if !self.types.is_empty() {
            let ts: Vec<&str> = self.types.iter().map(|s| s.as_str()).collect();
            parts.push(format!("TYPES: {}", ts.join(", ")));
        }
        if !self.imports.is_empty() {
            let imps: Vec<&str> = self.imports.iter().map(|s| s.as_str()).collect();
            parts.push(format!("IMPORTS: {}", imps.join(", ")));
        }
        if !self.patterns.is_empty() {
            let pats: Vec<&str> = self.patterns.iter().map(|s| s.as_str()).collect();
            parts.push(format!("PATTERNS: {}", pats.join(", ")));
        }
        if !self.languages.is_empty() {
            let langs: Vec<&str> = self.languages.iter().map(|s| s.as_str()).collect();
            parts.push(format!("LANGUAGES: {}", langs.join(", ")));
        }

        parts.join("\n")
    }

    fn merge(&mut self, other: &CodeContext) {
        self.functions.extend(other.functions.iter().cloned());
        self.types.extend(other.types.iter().cloned());
        self.imports.extend(other.imports.iter().cloned());
        self.languages.extend(other.languages.iter().cloned());
        self.patterns.extend(other.patterns.iter().cloned());
    }
}

/// A code block extracted from a conversation message.
struct CodeBlock {
    source: String,
    lang: Option<SupportLang>,
}

/// Extract code context from all messages in a conversation.
/// Scans for:
/// 1. Fenced markdown code blocks (```rust ... ```)
/// 2. Edit/Write tool_use blocks (old_string, new_string)
/// 3. tool_result content that contains code
pub fn extract_code_context(messages: &[Value]) -> CodeContext {
    let mut ctx = CodeContext::default();

    for msg in messages {
        let msg_data = super::get_message_data(msg);

        // Check for tool_use blocks (Edit/Write with code)
        if let Some(content) = msg_data.get("content").and_then(|v| v.as_array()) {
            for item in content {
                if item.get("type").and_then(|v| v.as_str()) == Some("tool_use") {
                    extract_from_tool_use(item, &mut ctx);
                }
                if item.get("type").and_then(|v| v.as_str()) == Some("tool_result") {
                    if let Some(text) = item.get("content").and_then(|v| v.as_str()) {
                        extract_from_fenced_blocks(text, &mut ctx);
                    }
                }
            }
        }

        // Check for plain text content with fenced blocks
        if let Some(text) = msg_data.get("content").and_then(|v| v.as_str()) {
            extract_from_fenced_blocks(text, &mut ctx);
        }
    }

    ctx
}

/// Extract code context from a tool_use block (Edit, Write, MultiEdit).
fn extract_from_tool_use(item: &Value, ctx: &mut CodeContext) {
    let tool_name = item
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_lowercase();

    let input = match item.get("input") {
        Some(v) => v,
        None => return,
    };

    // Detect language from file_path
    let file_path = input
        .get("file_path")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let lang = lang_from_path(file_path);

    if tool_name.contains("edit") || tool_name.contains("write") || tool_name.contains("multiedit")
    {
        // Extract from old_string and new_string
        for field in &["old_string", "new_string", "content"] {
            if let Some(code) = input.get(*field).and_then(|v| v.as_str()) {
                if let Some(lang) = lang {
                    let block_ctx = analyze_code(code, lang);
                    ctx.merge(&block_ctx);
                }
            }
        }
    }
}

/// Extract code from fenced markdown blocks (```lang ... ```).
fn extract_from_fenced_blocks(text: &str, ctx: &mut CodeContext) {
    let blocks = parse_fenced_blocks(text);
    for block in blocks {
        if let Some(lang) = block.lang {
            let block_ctx = analyze_code(&block.source, lang);
            ctx.merge(&block_ctx);
        }
    }
}

/// Parse fenced code blocks from markdown text.
fn parse_fenced_blocks(text: &str) -> Vec<CodeBlock> {
    let mut blocks = Vec::new();
    let mut lines = text.lines().peekable();

    while let Some(line) = lines.next() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") && trimmed.len() > 3 {
            let lang_tag = trimmed[3..].split_whitespace().next().unwrap_or("");
            let (lang, _) = lang_from_tag(lang_tag);

            let mut source = String::new();
            for inner_line in lines.by_ref() {
                if inner_line.trim().starts_with("```") {
                    break;
                }
                source.push_str(inner_line);
                source.push('\n');
            }

            if !source.trim().is_empty() {
                blocks.push(CodeBlock { source, lang });
            }
        }
    }

    blocks
}

/// Analyze a code snippet with ast-grep and extract structural metadata.
fn analyze_code(source: &str, lang: SupportLang) -> CodeContext {
    // Skip very short snippets (likely not useful)
    if source.len() < 10 {
        return CodeContext::default();
    }

    // Use catch_unwind for robustness (tree-sitter can panic on malformed input)
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        analyze_code_inner(source, lang)
    }));

    result.unwrap_or_default()
}

fn analyze_code_inner(source: &str, lang: SupportLang) -> CodeContext {
    let mut ctx = CodeContext::default();
    ctx.languages.insert(lang_display_name(lang).to_string());

    let grep = lang.ast_grep(source);
    let root = grep.root();

    // Extract function/method definitions
    for kind in func_kinds(lang) {
        let matcher = KindMatcher::new(kind, lang);
        for node in root.find_all(&matcher) {
            if let Some(name) = extract_name_from_def(&node, lang) {
                ctx.functions.insert(name);
            }
        }
    }

    // Extract type definitions (struct, class, interface, enum, trait)
    for kind in type_kinds(lang) {
        let matcher = KindMatcher::new(kind, lang);
        for node in root.find_all(&matcher) {
            if let Some(name) = extract_name_from_def(&node, lang) {
                ctx.types.insert(name);
            }
        }
    }

    // Extract imports
    for kind in import_kinds(lang) {
        let matcher = KindMatcher::new(kind, lang);
        for node in root.find_all(&matcher) {
            let text = node.text().to_string();
            // Truncate long import lines
            let import = if text.len() > 100 {
                format!("{}...", &text[..97])
            } else {
                text
            };
            ctx.imports.insert(import);
        }
    }

    // Detect code patterns
    detect_patterns(source, lang, &mut ctx);

    ctx
}

/// Get function definition kind names for a language.
pub(crate) fn func_kinds(lang: SupportLang) -> &'static [&'static str] {
    match lang {
        SupportLang::Rust => &["function_item"],
        SupportLang::Python => &["function_definition"],
        SupportLang::TypeScript | SupportLang::Tsx | SupportLang::JavaScript => &[
            "function_declaration",
            "method_definition",
            "arrow_function",
        ],
        SupportLang::Go => &["function_declaration", "method_declaration"],
        _ => &["function_definition"],
    }
}

/// Get type definition kind names for a language.
pub(crate) fn type_kinds(lang: SupportLang) -> &'static [&'static str] {
    match lang {
        SupportLang::Rust => &["struct_item", "enum_item", "trait_item", "type_item"],
        SupportLang::Python => &["class_definition"],
        SupportLang::TypeScript | SupportLang::Tsx => &[
            "class_declaration",
            "interface_declaration",
            "type_alias_declaration",
            "enum_declaration",
        ],
        SupportLang::JavaScript => &["class_declaration"],
        SupportLang::Go => &["type_declaration"],
        _ => &["class_definition"],
    }
}

/// Get import kind names for a language.
pub(crate) fn import_kinds(lang: SupportLang) -> &'static [&'static str] {
    match lang {
        SupportLang::Rust => &["use_declaration"],
        SupportLang::Python => &["import_statement", "import_from_statement"],
        SupportLang::TypeScript | SupportLang::Tsx | SupportLang::JavaScript => {
            &["import_statement"]
        }
        SupportLang::Go => &["import_declaration"],
        _ => &["import_statement"],
    }
}

/// Extract the name identifier from a definition node.
pub(crate) fn extract_name_from_def<D: ast_grep_core::Doc>(
    node: &ast_grep_core::NodeMatch<'_, D>,
    _lang: SupportLang,
) -> Option<String> {
    // The name is typically the first named child with kind "identifier" or "name"
    for child in node.children() {
        let kind = child.kind();
        let kind_str = kind.as_ref();
        if kind_str == "identifier"
            || kind_str == "name"
            || kind_str == "type_identifier"
            || kind_str == "property_identifier"
        {
            return Some(child.text().to_string());
        }
    }
    None
}

/// Detect high-level code patterns via keyword matching.
fn detect_patterns(source: &str, lang: SupportLang, ctx: &mut CodeContext) {
    // Simple keyword-based pattern detection (fast, doesn't need AST)
    let lower = source.to_lowercase();

    match lang {
        SupportLang::Rust => {
            if lower.contains("async fn") || lower.contains("async move") {
                ctx.patterns.insert("async".to_string());
            }
            if lower.contains("unsafe") {
                ctx.patterns.insert("unsafe".to_string());
            }
            if lower.contains(".unwrap()") {
                ctx.patterns.insert("unwrap_usage".to_string());
            }
            if lower.contains("impl ") && lower.contains(" for ") {
                ctx.patterns.insert("trait_impl".to_string());
            }
            if lower.contains("#[test]") || lower.contains("#[tokio::test]") {
                ctx.patterns.insert("test".to_string());
            }
            if lower.contains("result<") || lower.contains("-> result") {
                ctx.patterns.insert("error_handling".to_string());
            }
        }
        SupportLang::Python => {
            if lower.contains("async def") || lower.contains("await ") {
                ctx.patterns.insert("async".to_string());
            }
            if lower.contains("try:") && lower.contains("except") {
                ctx.patterns.insert("error_handling".to_string());
            }
            if lower.contains("def test_") || lower.contains("@pytest") {
                ctx.patterns.insert("test".to_string());
            }
            if lower.contains("class ") && lower.contains("(") {
                ctx.patterns.insert("inheritance".to_string());
            }
        }
        SupportLang::TypeScript | SupportLang::Tsx | SupportLang::JavaScript => {
            if lower.contains("async ") || lower.contains("await ") {
                ctx.patterns.insert("async".to_string());
            }
            if lower.contains("try {") || lower.contains("try{") {
                ctx.patterns.insert("error_handling".to_string());
            }
            if lower.contains("describe(") || lower.contains("it(") || lower.contains("test(") {
                ctx.patterns.insert("test".to_string());
            }
            if lower.contains("interface ") || lower.contains(": type") {
                ctx.patterns.insert("typing".to_string());
            }
        }
        SupportLang::Go => {
            if lower.contains("go func") || lower.contains("goroutine") {
                ctx.patterns.insert("concurrency".to_string());
            }
            if lower.contains("if err != nil") {
                ctx.patterns.insert("error_handling".to_string());
            }
            if lower.contains("func test") {
                ctx.patterns.insert("test".to_string());
            }
        }
        _ => {}
    }
}

/// Map a file path string to a SupportLang (public for quality module).
pub fn lang_from_path_str(path: &str) -> Option<SupportLang> {
    lang_from_path(path)
}

/// Map a file extension to a SupportLang.
fn lang_from_path(path: &str) -> Option<SupportLang> {
    let ext = path.rsplit('.').next()?;
    match ext.to_lowercase().as_str() {
        "rs" => Some(SupportLang::Rust),
        "py" => Some(SupportLang::Python),
        "ts" => Some(SupportLang::TypeScript),
        "tsx" => Some(SupportLang::Tsx),
        "js" | "mjs" | "jsx" => Some(SupportLang::JavaScript),
        "go" => Some(SupportLang::Go),
        _ => None,
    }
}

/// Map a markdown language tag to a SupportLang.
fn lang_from_tag(tag: &str) -> (Option<SupportLang>, &str) {
    match tag.to_lowercase().as_str() {
        "rust" | "rs" => (Some(SupportLang::Rust), "Rust"),
        "python" | "py" => (Some(SupportLang::Python), "Python"),
        "typescript" | "ts" => (Some(SupportLang::TypeScript), "TypeScript"),
        "tsx" => (Some(SupportLang::Tsx), "TSX"),
        "javascript" | "js" => (Some(SupportLang::JavaScript), "JavaScript"),
        "go" | "golang" => (Some(SupportLang::Go), "Go"),
        _ => (None, tag),
    }
}

/// Human-readable language name.
fn lang_display_name(lang: SupportLang) -> &'static str {
    match lang {
        SupportLang::Rust => "Rust",
        SupportLang::Python => "Python",
        SupportLang::TypeScript => "TypeScript",
        SupportLang::Tsx => "TSX",
        SupportLang::JavaScript => "JavaScript",
        SupportLang::Go => "Go",
        _ => "Unknown",
    }
}

// ─── AST Diffing (v9 code evolution tracking) ───

/// Structural diff between two code versions.
#[derive(Debug, Clone, Default, Serialize)]
pub struct AstDiff {
    pub functions_added: Vec<String>,
    pub functions_removed: Vec<String>,
    pub types_added: Vec<String>,
    pub types_removed: Vec<String>,
    pub imports_added: Vec<String>,
    pub imports_removed: Vec<String>,
}

impl AstDiff {
    /// Returns true if nothing structural changed.
    pub fn is_empty(&self) -> bool {
        self.functions_added.is_empty()
            && self.functions_removed.is_empty()
            && self.types_added.is_empty()
            && self.types_removed.is_empty()
            && self.imports_added.is_empty()
            && self.imports_removed.is_empty()
    }
}

/// Compute structural diff between before and after code snippets.
/// Uses the existing AST extraction to get symbols from each, then set-diffs.
pub fn compute_ast_diff(before: &str, after: &str, language: &str) -> AstDiff {
    let before_syms = std::panic::catch_unwind(|| extract_symbols_from_source(before, language))
        .unwrap_or_default();
    let after_syms = std::panic::catch_unwind(|| extract_symbols_from_source(after, language))
        .unwrap_or_default();

    AstDiff {
        functions_added: set_diff(&after_syms.0, &before_syms.0),
        functions_removed: set_diff(&before_syms.0, &after_syms.0),
        types_added: set_diff(&after_syms.1, &before_syms.1),
        types_removed: set_diff(&before_syms.1, &after_syms.1),
        imports_added: set_diff(&after_syms.2, &before_syms.2),
        imports_removed: set_diff(&before_syms.2, &after_syms.2),
    }
}

/// Extract (functions, types, imports) from raw source code as BTreeSets.
/// Reuses the existing `func_kinds`, `type_kinds`, `import_kinds`, and
/// `extract_name_from_def` helpers already defined in this module.
fn extract_symbols_from_source(
    source: &str,
    language: &str,
) -> (BTreeSet<String>, BTreeSet<String>, BTreeSet<String>) {
    let mut functions = BTreeSet::new();
    let mut types = BTreeSet::new();
    let mut imports = BTreeSet::new();

    let lang = match language.to_lowercase().as_str() {
        "rust" | "rs" => Some(SupportLang::Rust),
        "python" | "py" => Some(SupportLang::Python),
        "typescript" | "ts" | "tsx" => Some(SupportLang::TypeScript),
        "javascript" | "js" | "jsx" => Some(SupportLang::JavaScript),
        "go" => Some(SupportLang::Go),
        _ => None,
    };

    let lang = match lang {
        Some(l) => l,
        None => return (functions, types, imports),
    };

    // Skip very short snippets (same threshold as analyze_code)
    if source.len() < 10 {
        return (functions, types, imports);
    }

    let grep = lang.ast_grep(source);
    let root = grep.root();

    // Extract functions using existing func_kinds helper
    for kind in func_kinds(lang) {
        let matcher = KindMatcher::new(kind, lang);
        for node in root.find_all(&matcher) {
            if let Some(name) = extract_name_from_def(&node, lang) {
                functions.insert(name);
            }
        }
    }

    // Extract types using existing type_kinds helper
    for kind in type_kinds(lang) {
        let matcher = KindMatcher::new(kind, lang);
        for node in root.find_all(&matcher) {
            if let Some(name) = extract_name_from_def(&node, lang) {
                types.insert(name);
            }
        }
    }

    // Extract imports using existing import_kinds helper
    for kind in import_kinds(lang) {
        let matcher = KindMatcher::new(kind, lang);
        for node in root.find_all(&matcher) {
            let text = node.text().to_string();
            let truncated: String = text.chars().take(200).collect();
            if !truncated.is_empty() {
                imports.insert(truncated);
            }
        }
    }

    (functions, types, imports)
}

/// Set difference: elements in `a` but not in `b`.
fn set_diff(a: &BTreeSet<String>, b: &BTreeSet<String>) -> Vec<String> {
    a.difference(b).cloned().collect()
}
