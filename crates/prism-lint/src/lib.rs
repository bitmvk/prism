use std::fs;
use std::path::{Path, PathBuf};

pub const NO_COMMENTS_RULE: &str = "comments are not allowed in Prism: the code must explain itself \
through names, types and structure. Instead of commenting, rename, extract a function or a named \
constant, introduce a type, or write a test that pins the behaviour.";

pub const WORKSPACE_PATHS_OUTSIDE_THE_CRATES: [&str; 8] = [
    "../../.cargo",
    "../../.git-blame-ignore-revs",
    "../../.gitignore",
    "../../.gitmodules",
    "../../Cargo.toml",
    "../../models",
    "../../rust-toolchain.toml",
    "../../scripts",
];
const SKIPPED_NAMES: [&str; 3] = ["target", "libjxl", ".git"];
const MAX_REPORTED: usize = 50;

pub fn deny_comments_in_build_script(paths_outside_the_crate: &[&str]) {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("run from build.rs"));
    let roots: Vec<PathBuf> = std::iter::once(manifest.clone())
        .chain(paths_outside_the_crate.iter().map(|p| manifest.join(p)))
        .collect();
    for root in &roots {
        println!("cargo::rerun-if-changed={}", root.display());
    }
    let comments = find_comments(&roots);
    if comments.is_empty() {
        return;
    }
    println!("cargo::error={NO_COMMENTS_RULE}");
    for comment in comments.iter().take(MAX_REPORTED) {
        println!(
            "cargo::error=comment at {}:{}",
            comment.file.display(),
            comment.line
        );
    }
    if comments.len() > MAX_REPORTED {
        println!(
            "cargo::error=... and {} more",
            comments.len() - MAX_REPORTED
        );
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Comment {
    pub file: PathBuf,
    pub line: usize,
}

pub fn find_comments(roots: &[PathBuf]) -> Vec<Comment> {
    let mut files = Vec::new();
    for root in roots {
        collect_files(root, &mut files);
    }
    files.sort();
    let mut comments = Vec::new();
    for file in files {
        let Some(syntax) = Syntax::of(&file) else {
            continue;
        };
        let source = fs::read_to_string(&file)
            .unwrap_or_else(|e| panic!("{} is read as text: {e}", file.display()));
        for line in comment_lines(&source, syntax) {
            comments.push(Comment {
                file: file.clone(),
                line,
            });
        }
    }
    comments
}

fn collect_files(path: &Path, files: &mut Vec<PathBuf>) {
    let is_skipped = path
        .file_name()
        .is_some_and(|name| SKIPPED_NAMES.iter().any(|s| name == *s));
    if is_skipped {
        return;
    }
    if path.is_file() {
        files.push(path.to_path_buf());
        return;
    }
    let entries = fs::read_dir(path)
        .unwrap_or_else(|e| panic!("{} is a file or a folder: {e}", path.display()));
    for entry in entries {
        let entry = entry.unwrap_or_else(|e| panic!("{} is listed: {e}", path.display()));
        collect_files(&entry.path(), files);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Syntax {
    CLike,
    Toml,
    Shell,
    Python,
    Xml,
    Luau,
}

impl Syntax {
    pub fn of(path: &Path) -> Option<Self> {
        const HASH_COMMENTED_NAMES: [&str; 4] = [
            "CMakeLists.txt",
            ".gitignore",
            ".gitmodules",
            ".git-blame-ignore-revs",
        ];
        let name = path.file_name()?.to_str()?;
        if HASH_COMMENTED_NAMES.contains(&name) {
            return Some(Self::Shell);
        }
        let extension = path.extension()?.to_str()?;
        match extension {
            "rs" | "wgsl" | "kt" | "c" => Some(Self::CLike),
            "toml" => Some(Self::Toml),
            "sh" | "pro" => Some(Self::Shell),
            "py" => Some(Self::Python),
            "xml" | "svg" => Some(Self::Xml),
            "luau" => Some(Self::Luau),
            _ => None,
        }
    }
}

pub fn comment_lines(source: &str, syntax: Syntax) -> Vec<usize> {
    let mut lines = match syntax {
        Syntax::CLike => slash_comment_lines(source),
        Syntax::Toml => hash_comment_lines(source, &TOML),
        Syntax::Shell => hash_comment_lines(source, &SHELL),
        Syntax::Python => hash_comment_lines(source, &PYTHON),
        Syntax::Xml => xml_comment_lines(source),
        Syntax::Luau => dash_comment_lines(source),
    };
    lines.dedup();
    lines
}

struct Cursor<'a> {
    chars: &'a [char],
    at: usize,
    line: usize,
}

impl<'a> Cursor<'a> {
    fn at_the_start_of(chars: &'a [char]) -> Self {
        Self {
            chars,
            at: 0,
            line: 1,
        }
    }

    fn peek(&self, offset: usize) -> Option<char> {
        self.chars.get(self.at + offset).copied()
    }

    fn starts_with(&self, text: &str) -> bool {
        text.chars()
            .enumerate()
            .all(|(i, c)| self.peek(i) == Some(c))
    }

    fn advance(&mut self) -> Option<char> {
        let c = self.peek(0)?;
        self.at += 1;
        if c == '\n' {
            self.line += 1;
        }
        Some(c)
    }

    fn advance_by(&mut self, count: usize) {
        for _ in 0..count {
            self.advance();
        }
    }

    fn skip_to_end_of_line(&mut self) {
        while self.peek(0).is_some_and(|c| c != '\n') {
            self.advance();
        }
    }

    fn previous(&self) -> Option<char> {
        self.at.checked_sub(1).map(|i| self.chars[i])
    }

    fn previous_is_identifier(&self) -> bool {
        self.previous().is_some_and(is_identifier_char)
    }

    fn is_at_word_start(&self) -> bool {
        self.previous().is_none_or(char::is_whitespace)
    }

    fn is_first_on_its_line(&self) -> bool {
        self.chars[..self.at]
            .iter()
            .rev()
            .take_while(|c| **c != '\n')
            .all(|c| c.is_whitespace())
    }
}

fn is_identifier_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn slash_comment_lines(source: &str) -> Vec<usize> {
    let chars: Vec<char> = source.chars().collect();
    let mut cursor = Cursor::at_the_start_of(&chars);
    let mut lines = Vec::new();
    while let Some(c) = cursor.peek(0) {
        if cursor.starts_with("//") {
            lines.push(cursor.line);
            cursor.skip_to_end_of_line();
        } else if cursor.starts_with("/*") {
            skip_block_comment(&mut cursor, &mut lines);
        } else if is_doc_attribute(&cursor) {
            lines.push(cursor.line);
            cursor.advance();
        } else if let Some(hashes) = raw_string_opening(&cursor) {
            skip_raw_string(&mut cursor, hashes, &mut lines);
        } else if c == '"' {
            skip_string(&mut cursor, "\"", Escapes::Honoured, &mut lines);
        } else if c == '\'' {
            skip_char_literal_or_lifetime(&mut cursor);
        } else {
            cursor.advance();
        }
    }
    lines
}

fn is_doc_attribute(cursor: &Cursor) -> bool {
    const OPENING: &str = "[doc";
    cursor.starts_with(OPENING)
        && (OPENING.len()..)
            .map_while(|i| cursor.peek(i))
            .find(|c| !c.is_whitespace())
            == Some('=')
}

fn skip_block_comment(cursor: &mut Cursor, lines: &mut Vec<usize>) {
    let mut depth = 0;
    while cursor.peek(0).is_some() {
        if cursor.starts_with("/*") {
            depth += 1;
            lines.push(cursor.line);
            cursor.advance_by(2);
        } else if cursor.starts_with("*/") {
            depth -= 1;
            cursor.advance_by(2);
            if depth == 0 {
                return;
            }
        } else {
            lines.push(cursor.line);
            cursor.advance();
        }
    }
}

struct RawStringOpening {
    prefix_len: usize,
    hashes: usize,
}

fn raw_string_opening(cursor: &Cursor) -> Option<RawStringOpening> {
    if cursor.previous_is_identifier() {
        return None;
    }
    let prefix_len = ["br", "cr", "r"]
        .iter()
        .find(|p| cursor.starts_with(p))?
        .len();
    let hashes = (prefix_len..)
        .take_while(|&i| cursor.peek(i) == Some('#'))
        .count();
    (cursor.peek(prefix_len + hashes) == Some('"'))
        .then_some(RawStringOpening { prefix_len, hashes })
}

fn skip_raw_string(cursor: &mut Cursor, opening: RawStringOpening, lines: &mut Vec<usize>) {
    cursor.advance_by(opening.prefix_len + opening.hashes);
    let closing: String = std::iter::once('"')
        .chain(std::iter::repeat_n('#', opening.hashes))
        .collect();
    skip_string(cursor, &closing, Escapes::Ignored, lines);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Escapes {
    Honoured,
    Ignored,
}

fn skip_string(
    cursor: &mut Cursor,
    closing: &str,
    escapes: Escapes,
    comments_in_embedded_code: &mut Vec<usize>,
) {
    cursor.advance();
    let mut spans_lines = false;
    let mut found = Vec::new();
    while cursor.peek(0).is_some() && !cursor.starts_with(closing) {
        if cursor.is_at_word_start() && opens_a_comment_of_embedded_code(cursor) {
            found.push(cursor.line);
        }
        match cursor.advance() {
            Some('\\') if escapes == Escapes::Honoured => {
                cursor.advance();
            }
            Some('\n') => spans_lines = true,
            _ => {}
        }
    }
    cursor.advance_by(closing.chars().count());
    if spans_lines {
        comments_in_embedded_code.append(&mut found);
    }
}

fn opens_a_comment_of_embedded_code(cursor: &Cursor) -> bool {
    ["//", "/*", "-- "].iter().any(|o| cursor.starts_with(o))
}

fn skip_escaped_char_literal(cursor: &mut Cursor) {
    cursor.advance_by(3);
    while cursor.advance().is_some_and(|c| c != '\'') {}
}

fn skip_char_literal_or_lifetime(cursor: &mut Cursor) {
    if cursor.peek(1) == Some('\\') {
        skip_escaped_char_literal(cursor);
    } else if cursor.peek(2) == Some('\'') {
        cursor.advance_by(3);
    } else {
        cursor.advance();
    }
}

struct HashSyntax {
    comment_opens: fn(&Cursor) -> bool,
    has_triple_quotes: bool,
    has_docstrings: bool,
}

const TOML: HashSyntax = HashSyntax {
    comment_opens: |_| true,
    has_triple_quotes: true,
    has_docstrings: false,
};
const SHELL: HashSyntax = HashSyntax {
    comment_opens: |cursor| cursor.is_at_word_start(),
    has_triple_quotes: false,
    has_docstrings: false,
};
const PYTHON: HashSyntax = HashSyntax {
    comment_opens: |_| true,
    has_triple_quotes: true,
    has_docstrings: true,
};

fn hash_comment_lines(source: &str, syntax: &HashSyntax) -> Vec<usize> {
    const TRIPLE_QUOTES: [&str; 2] = ["\"\"\"", "'''"];
    let chars: Vec<char> = source.chars().collect();
    let mut cursor = Cursor::at_the_start_of(&chars);
    let mut lines = Vec::new();
    let mut open_brackets = 0_usize;
    if cursor.starts_with("#!") {
        cursor.skip_to_end_of_line();
    }
    while let Some(c) = cursor.peek(0) {
        let is_quote = matches!(c, '"' | '\'');
        if is_quote && syntax.has_docstrings && open_brackets == 0 && cursor.is_first_on_its_line()
        {
            lines.push(cursor.line);
        }
        let triple_quote = TRIPLE_QUOTES
            .into_iter()
            .find(|q| syntax.has_triple_quotes && cursor.starts_with(q));
        if let Some(quote) = triple_quote {
            skip_triple_quoted(&mut cursor, quote);
        } else if is_quote {
            skip_quoted_on_one_line(&mut cursor, c);
        } else if c == '#' && (syntax.comment_opens)(&cursor) {
            lines.push(cursor.line);
            cursor.skip_to_end_of_line();
        } else {
            match c {
                '(' | '[' | '{' => open_brackets += 1,
                ')' | ']' | '}' => open_brackets = open_brackets.saturating_sub(1),
                _ => {}
            }
            cursor.advance();
        }
    }
    lines
}

fn skip_triple_quoted(cursor: &mut Cursor, quote: &str) {
    cursor.advance_by(quote.len());
    while cursor.peek(0).is_some() && !cursor.starts_with(quote) {
        cursor.advance();
    }
    cursor.advance_by(quote.len());
}

fn skip_quoted_on_one_line(cursor: &mut Cursor, quote: char) {
    cursor.advance();
    while let Some(c) = cursor.peek(0).filter(|c| *c != '\n') {
        cursor.advance();
        if c == quote {
            return;
        }
        if c == '\\' && cursor.peek(0) != Some('\n') {
            cursor.advance();
        }
    }
}

fn long_bracket_level(cursor: &Cursor, from: usize) -> Option<usize> {
    if cursor.peek(from) != Some('[') {
        return None;
    }
    let level = (from + 1..)
        .take_while(|&i| cursor.peek(i) == Some('='))
        .count();
    (cursor.peek(from + 1 + level) == Some('[')).then_some(level)
}

fn skip_long_bracket(cursor: &mut Cursor, level: usize, lines: Option<&mut Vec<usize>>) {
    let closing: String = std::iter::once(']')
        .chain(std::iter::repeat_n('=', level))
        .chain(std::iter::once(']'))
        .collect();
    cursor.advance_by(level + 2);
    let mut lines = lines;
    while cursor.peek(0).is_some() && !cursor.starts_with(&closing) {
        if let Some(lines) = lines.as_deref_mut() {
            lines.push(cursor.line);
        }
        cursor.advance();
    }
    cursor.advance_by(closing.chars().count());
}

const LUAU_DIRECTIVE_OPENING: &str = "--!";

fn luau_directive_length(cursor: &Cursor) -> Option<usize> {
    if !cursor.starts_with(LUAU_DIRECTIVE_OPENING) {
        return None;
    }
    let opening = LUAU_DIRECTIVE_OPENING.chars().count();
    let word = (opening..)
        .take_while(|&i| cursor.peek(i).is_some_and(|c| c.is_ascii_alphabetic()))
        .count();
    let ends_the_token = cursor.peek(opening + word).is_none_or(char::is_whitespace);
    (word > 0 && ends_the_token).then_some(opening + word)
}

fn dash_comment_lines(source: &str) -> Vec<usize> {
    let chars: Vec<char> = source.chars().collect();
    let mut cursor = Cursor::at_the_start_of(&chars);
    let mut lines = Vec::new();
    while let Some(c) = cursor.peek(0) {
        if let Some(directive) = luau_directive_length(&cursor) {
            cursor.advance_by(directive);
        } else if cursor.starts_with("--") {
            lines.push(cursor.line);
            match long_bracket_level(&cursor, 2) {
                Some(level) => {
                    cursor.advance_by(2);
                    skip_long_bracket(&mut cursor, level, Some(&mut lines));
                }
                None => cursor.skip_to_end_of_line(),
            }
        } else if let Some(level) = long_bracket_level(&cursor, 0) {
            skip_long_bracket(&mut cursor, level, None);
        } else if c == '`' {
            skip_interpolated_string(&mut cursor);
        } else if c == '"' || c == '\'' {
            skip_string(
                &mut cursor,
                &c.to_string(),
                Escapes::Honoured,
                &mut Vec::new(),
            );
        } else {
            cursor.advance();
        }
    }
    lines
}

fn skip_interpolated_string(cursor: &mut Cursor) {
    cursor.advance();
    while let Some(c) = cursor.advance() {
        match c {
            '\\' => {
                cursor.advance();
            }
            '`' => return,
            '{' => skip_interpolation(cursor),
            _ => {}
        }
    }
}

fn skip_interpolation(cursor: &mut Cursor) {
    let mut depth = 1;
    while let Some(c) = cursor.peek(0) {
        match c {
            '`' => skip_interpolated_string(cursor),
            '"' | '\'' => skip_string(cursor, &c.to_string(), Escapes::Honoured, &mut Vec::new()),
            _ => {
                cursor.advance();
                depth += match c {
                    '{' => 1,
                    '}' => -1,
                    _ => 0,
                };
                if depth == 0 {
                    return;
                }
            }
        }
    }
}

fn xml_comment_lines(source: &str) -> Vec<usize> {
    let line_of = |offset: usize| source[..offset].matches('\n').count() + 1;
    let mut lines = Vec::new();
    let mut rest_from = 0;
    while let Some(start) = source[rest_from..].find("<!--").map(|i| i + rest_from) {
        let end = source[start..]
            .find("-->")
            .map_or(source.len(), |i| start + i + 3);
        lines.extend(line_of(start)..=line_of(end));
        rest_from = end;
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slash(source: &str) -> Vec<usize> {
        comment_lines(source, Syntax::CLike)
    }

    #[test]
    fn finds_line_doc_and_block_comments() {
        assert_eq!(
            slash("a\n// x\n/// y\n//! z\nb /* c\nd */ e\n"),
            vec![2, 3, 4, 5, 6]
        );
    }

    #[test]
    fn nested_block_comments_end_at_the_outer_close() {
        assert_eq!(slash("/* /* */ still */\ncode\n"), vec![1]);
    }

    #[test]
    fn slashes_inside_strings_and_chars_are_code() {
        assert_eq!(
            slash(
                "let u = \"https://x\";\nlet c = '/';\nlet b = '\\\\'; let q = '\\'';\nlet e = \"\\\"//\";\n"
            ),
            Vec::<usize>::new()
        );
    }

    #[test]
    fn lifetimes_do_not_open_char_literals() {
        assert_eq!(slash("fn f<'a>(x: &'a str) {}\n// c\n"), vec![2]);
    }

    #[test]
    fn strings_on_one_line_hide_slashes_and_code_in_longer_ones_is_checked() {
        let source = "let s = r#\"a // \"b\" \"#;\nlet w = r\"\n  // shader note\n  x\";\nlet r#type = 1;\nconst S: &str = \"\n// wgsl\nx\";\n";
        assert_eq!(slash(source), vec![3, 7]);
    }

    #[test]
    fn code_in_a_string_over_several_lines_is_checked_for_trailing_and_block_comments_and_luau_dashes()
     {
        let source = "let s = r#\"\nlet a = 1; // b\n/* c */ d\n  -- e\nx --y https://z\n\"#;\n";
        assert_eq!(slash(source), vec![2, 3, 4]);
    }

    #[test]
    fn a_string_continued_over_source_lines_without_line_breaks_is_one_line() {
        assert_eq!(slash("let s = \"a // b\\\n // c\";\n"), Vec::<usize>::new());
    }

    #[test]
    fn a_doc_attribute_is_a_comment_and_doc_hidden_is_not() {
        let source = "#[doc = \"a\"]\nfn f() {}\n#[doc(hidden)]\nfn g() {}\n#![doc=\"b\"]\n";
        assert_eq!(slash(source), vec![1, 5]);
    }

    #[test]
    fn toml_hash_outside_strings_is_a_comment() {
        let source = "a = \"#x\" # c\n# d\nb = '''\n# kept\n'''\n";
        assert_eq!(comment_lines(source, Syntax::Toml), vec![1, 2]);
    }

    #[test]
    fn xml_comments_cover_every_line_they_span() {
        let source = "<a>\n<!-- one\ntwo -->\n<b/>\n";
        assert_eq!(comment_lines(source, Syntax::Xml), vec![2, 3]);
    }

    #[test]
    fn luau_dashes_outside_strings_are_comments_and_long_ones_cover_every_line() {
        let source = "--!strict\nlocal a = 1 -- c\nlocal s = \"--x\" .. '--y' .. `--{z}`\nlocal l = [==[\n-- kept\n]==]\n--[[ one\ntwo ]] b()\nlocal n = 2 - -1\n";
        assert_eq!(
            comment_lines(source, Syntax::Luau),
            vec![2, 7, 8],
            "the first line's mode directive is not a comment"
        );
    }

    #[test]
    fn only_a_luau_directive_token_is_exempt_and_the_rest_of_its_line_is_checked() {
        let source = "--!strict\n--!native -- c\nlocal a = 1 --!strict\n--! strict\n--!strict-ish\nlocal b = 2 --!optimize x\n";
        assert_eq!(comment_lines(source, Syntax::Luau), vec![2, 4, 5]);
    }

    #[test]
    fn a_backtick_inside_an_interpolation_does_not_end_the_string() {
        let source = "local s = `a {f(`--{b}`, { k = \"}\" })} --c`\nlocal t = 1 -- d\n";
        assert_eq!(comment_lines(source, Syntax::Luau), vec![2]);
    }

    #[test]
    fn python_hash_outside_strings_is_a_comment_anywhere_on_its_line() {
        let source = "x = 1# c\n# d\ny = \"#not\" + '#not'\nz = f\"{d['#']}\"  # e\n";
        assert_eq!(comment_lines(source, Syntax::Python), vec![1, 2, 4]);
    }

    #[test]
    fn a_python_shebang_is_allowed_on_the_first_line_only() {
        let source = "#!/usr/bin/env python3\nx = 1\n#!/not/a/shebang\n";
        assert_eq!(comment_lines(source, Syntax::Python), vec![3]);
    }

    #[test]
    fn a_python_docstring_is_a_comment_reported_once_and_a_string_that_is_a_value_is_not() {
        let source = "\"\"\"Usage:\n  run it  # with flags\n\"\"\"\ndef f():\n    'one # line'\n    return g(\n        \"\"\"a # b\"\"\"\n    )  # c\nT = \"\"\"\n# kept\n\"\"\"\n";
        assert_eq!(comment_lines(source, Syntax::Python), vec![1, 5, 8]);
    }

    #[test]
    fn shell_hash_counts_only_at_word_start_and_skips_shebang() {
        let source = "#!/bin/bash\necho ${#x} $#\n  # c\nx=1 # d\n";
        assert_eq!(comment_lines(source, Syntax::Shell), vec![3, 4]);
    }
}
