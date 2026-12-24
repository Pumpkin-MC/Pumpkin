//! Lays out the generated code so that a small change in the data is a small diff.
//!
//! rustfmt gives up on a whole item if one literal in it is too wide or if it is nested too
//! deeply, and it never touches macros with their own syntax such as `phf_map!`. All of these used
//! to end up as lines of up to several hundred kilobytes. They are taken out before rustfmt runs
//! and written by this module instead.
//!
//! Long lists are broken into lines at places that depend on their content and not on the
//! position, so an inserted value moves the values next to it and not everything after it.

use proc_macro2::{Delimiter, Group, Ident, Punct, Spacing, Span, TokenStream, TokenTree};
use quote::quote;

/// Marks text for [`rows`]. Never part of the output.
const ROWS_MACRO: &str = "__generated_rows";
const PLACEHOLDER: &str = "__generated_";
/// Wider literals are hidden from rustfmt.
const MAX_LITERAL_WIDTH: usize = 60;
/// The time rustfmt needs grows exponentially with the depth of an expression.
const MAX_DEPTH: usize = 20;
/// The widest line rustfmt writes if it can format an item.
const RUSTFMT_WIDTH: usize = 100;
/// Shorter lists of numbers are left to rustfmt.
const MIN_LIST_LENGTH: usize = 32;
/// Lines of numbers and bytes end within these widths.
const MIN_LINE_WIDTH: usize = 64;
const MAX_LINE_WIDTH: usize = 92;

/// Source lines that are written as they are, for tables with one row per line. They have to be
/// the only content of their brackets.
pub fn rows(lines: impl IntoIterator<Item = String>) -> TokenStream {
    let text = lines.into_iter().collect::<Vec<_>>().join("\n");
    let name = Ident::new(ROWS_MACRO, Span::call_site());
    quote! { #name!(#text) }
}

enum Part {
    Literal(String),
    /// A byte string, one escaped piece per line.
    Bytes(Vec<String>),
    /// The whole content of a pair of brackets.
    Rows(Vec<String>),
    /// A statement without its semicolon.
    Statement(TokenStream),
}

/// Formats code with `rustfmt` and lays out everything that it cannot handle.
pub fn format(tokens: TokenStream, rustfmt: impl Fn(&str) -> String) -> String {
    let mut parts = Parts::default();
    let code = parts.extract(tokens).to_string();
    let code = parts.print_statements(&rustfmt(&code));
    parts.restore(&code)
}

/// The parts of a file that rustfmt does not see.
#[derive(Default)]
struct Parts(Vec<Part>);

impl Parts {
    fn extract(&mut self, tokens: TokenStream) -> TokenStream {
        let mut output = TokenStream::new();
        for (statement, separator) in statements(tokens) {
            let is_block = statement
                .iter()
                .any(|token| matches!(token, TokenTree::Group(g) if has_statements(g)));
            let statement = self.extract_literals(statement);
            if !is_block && separator.is_some() && depth(&statement) > MAX_DEPTH {
                // `placeholder!();` is valid wherever an item or a statement is.
                let placeholder = self.add(Part::Statement(statement), 1);
                output.extend(quote! { #placeholder!() });
            } else {
                output.extend(statement);
            }
            output.extend(separator.map(TokenTree::from));
        }
        output
    }

    fn extract_literals(&mut self, tokens: Vec<TokenTree>) -> TokenStream {
        let mut output: Vec<TokenTree> = Vec::new();
        for token in tokens {
            // Attributes stay as they are.
            let is_attribute =
                matches!(output.last(), Some(TokenTree::Punct(punct)) if punct.as_char() == '#');
            match token {
                TokenTree::Literal(literal) => {
                    let text = literal.to_string();
                    output.push(if text.len() <= MAX_LITERAL_WIDTH {
                        literal.into()
                    } else if text.starts_with("b\"") {
                        let bytes = syn::parse_str::<syn::LitByteStr>(&text)
                            .expect("byte strings are valid literals")
                            .value();
                        self.add(Part::Bytes(byte_lines(&bytes)), 1)
                    } else {
                        self.add(Part::Literal(text), MAX_LITERAL_WIDTH)
                    });
                }
                TokenTree::Group(group) if !is_attribute => {
                    let macro_name = match output.as_slice() {
                        [.., TokenTree::Ident(name), TokenTree::Punct(punct)]
                            if punct.as_char() == '!' =>
                        {
                            name.to_string()
                        }
                        _ => String::new(),
                    };
                    if macro_name == ROWS_MACRO {
                        output.truncate(output.len() - 2);
                        let text: syn::LitStr =
                            syn::parse2(group.stream()).expect("rows are a string");
                        let lines = text.value().lines().map(String::from).collect();
                        output.push(self.add(Part::Rows(lines), 1));
                        continue;
                    }
                    let lines = if macro_name.starts_with("phf_") {
                        Some(entry_lines(group.stream()))
                    } else if group.delimiter() == Delimiter::Bracket {
                        number_lines(&group.stream())
                    } else {
                        None
                    };
                    let content = match lines {
                        Some(lines) if lines.is_empty() => TokenStream::new(),
                        Some(lines) => self.add(Part::Rows(lines), 1).into(),
                        None if has_statements(&group) => self.extract(group.stream()),
                        None => self.extract_literals(group.stream().into_iter().collect()),
                    };
                    output.push(Group::new(group.delimiter(), content).into());
                }
                other => output.push(other),
            }
        }
        output.into_iter().collect()
    }

    /// Stores a part and returns the identifier that stands for it, at least `width` wide.
    fn add(&mut self, part: Part, width: usize) -> TokenTree {
        let width = width.saturating_sub(PLACEHOLDER.len());
        let name = format!("{PLACEHOLDER}{:0>width$}", self.0.len());
        self.0.push(part);
        Ident::new(&name, Span::call_site()).into()
    }

    /// Splits a line at its first placeholder.
    fn next_part<'a>(&self, line: &'a str) -> Option<(&'a str, &Part, &'a str)> {
        let (before, after) = line.split_once(PLACEHOLDER)?;
        let digits = after.bytes().take_while(u8::is_ascii_digit).count();
        let index: usize = after[..digits].parse().expect("placeholders are numbered");
        Some((before, &self.0[index], &after[digits..]))
    }

    /// Prints the statements that were hidden from rustfmt, and those it gave up on.
    fn print_statements(&self, code: &str) -> String {
        let mut output = String::with_capacity(code.len());
        for line in code.lines() {
            let text = line.trim_start();
            let indent = line.len() - text.len();
            let statement = match self.next_part(text) {
                Some(("", Part::Statement(statement), _)) => Some(quote! { #statement; }),
                // This is not valid on its own if rustfmt did format it.
                _ if line.len() > RUSTFMT_WIDTH && !text.starts_with(['#', '/']) => {
                    text.parse().ok()
                }
                _ => None,
            };
            output.push_str(&line[..indent]);
            match statement {
                Some(statement) => print(statement, indent, true, &mut output),
                None => output.push_str(text),
            }
            output.push('\n');
        }
        output
    }

    fn restore(&self, code: &str) -> String {
        let mut output = String::with_capacity(code.len() * 2);
        for line in code.lines() {
            let indent = &line[..line.len() - line.trim_start().len()];
            let mut rest = line;
            while let Some((before, part, after)) = self.next_part(rest) {
                rest = after;
                match part {
                    Part::Literal(text) => {
                        output.push_str(before);
                        output.push_str(text);
                    }
                    Part::Bytes(lines) => {
                        output.push_str(before);
                        output.push_str("b\"\\\n");
                        for (i, line) in lines.iter().enumerate() {
                            output.push_str(indent);
                            output.push_str("    ");
                            output.push_str(line);
                            output.push_str(if i + 1 == lines.len() { "\"" } else { "\\\n" });
                        }
                    }
                    Part::Rows(lines) if before.trim().is_empty() => {
                        output.push_str(&indented(lines, indent));
                        rest = rest.strip_prefix(',').unwrap_or(rest);
                    }
                    Part::Rows(lines) => {
                        output.push_str(before.trim_end());
                        output.push('\n');
                        output.push_str(&indented(lines, &format!("{indent}    ")));
                        output.push('\n');
                        output.push_str(indent);
                        rest = rest.trim_start();
                    }
                    Part::Statement(_) => unreachable!("statements are already printed"),
                }
            }
            output.push_str(rest);
            output.push('\n');
        }
        output
    }
}

fn indented(lines: &[String], indent: &str) -> String {
    let lines: Vec<String> = lines.iter().map(|line| format!("{indent}{line}")).collect();
    lines.join("\n")
}

fn depth(tokens: &TokenStream) -> usize {
    let groups = tokens.clone().into_iter().filter_map(|token| match token {
        TokenTree::Group(group) => Some(depth(&group.stream()) + 1),
        _ => None,
    });
    groups.max().unwrap_or(0)
}

fn has_statements(group: &Group) -> bool {
    group.delimiter() == Delimiter::Brace
        && group.stream().into_iter().any(|token| match token {
            TokenTree::Punct(punct) => punct.as_char() == ';',
            TokenTree::Group(group) => has_statements(&group),
            _ => false,
        })
}

/// Splits tokens at a separator, and returns each piece with the separator after it.
fn split(tokens: TokenStream, separator: char) -> Vec<(Vec<TokenTree>, Option<Punct>)> {
    let mut pieces = Vec::new();
    let mut piece = Vec::new();
    for token in tokens {
        match token {
            TokenTree::Punct(punct) if punct.as_char() == separator => {
                pieces.push((std::mem::take(&mut piece), Some(punct)));
            }
            token => piece.push(token),
        }
    }
    if !piece.is_empty() {
        pieces.push((piece, None));
    }
    pieces
}

/// Splits tokens after every semicolon, and after every block that is followed by another item.
fn statements(tokens: TokenStream) -> Vec<(Vec<TokenTree>, Option<Punct>)> {
    let mut statements = Vec::new();
    for (tokens, separator) in split(tokens, ';') {
        let mut statement: Vec<TokenTree> = Vec::new();
        for token in tokens {
            let after_block = matches!(
                statement.last(),
                Some(TokenTree::Group(group)) if group.delimiter() == Delimiter::Brace
            );
            let starts_item = match &token {
                TokenTree::Ident(ident) => ident != "else",
                TokenTree::Punct(punct) => punct.as_char() == '#',
                _ => false,
            };
            if after_block && starts_item {
                statements.push((std::mem::take(&mut statement), None));
            }
            statement.push(token);
        }
        statements.push((statement, separator));
    }
    statements
}

fn hash(bytes: &[u8]) -> u32 {
    // FNV-1a, followed by a shift because its low bits are weak.
    let hash = bytes.iter().fold(0x811c_9dc5_u32, |hash, byte| {
        (hash ^ u32::from(*byte)).wrapping_mul(0x0100_0193)
    });
    hash >> 15
}

/// Whether a line that is `width` wide ends after a value.
fn ends_line(value: &[u8], width: usize) -> bool {
    width >= MAX_LINE_WIDTH || (width >= MIN_LINE_WIDTH && hash(value).is_multiple_of(4))
}

fn byte_lines(bytes: &[u8]) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    for (i, byte) in bytes.iter().enumerate() {
        match byte {
            // The line break before it would swallow a space.
            b' ' if line.is_empty() => line.push_str("\\x20"),
            b'\0' => line.push_str("\\0"),
            b'"' => line.push_str("\\\""),
            b'\\' => line.push_str("\\\\"),
            b' '..=b'~' => line.push(char::from(*byte)),
            _ => line.push_str(&format!("\\x{byte:02x}")),
        }
        if ends_line(&bytes[i.saturating_sub(3)..=i], line.len()) {
            lines.push(std::mem::take(&mut line));
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

/// One line per entry, for macros rustfmt does not know.
fn entry_lines(tokens: TokenStream) -> Vec<String> {
    split(tokens, ',')
        .into_iter()
        .map(|(entry, _)| {
            let mut line = String::new();
            print(entry, 0, false, &mut line);
            line.push(',');
            line
        })
        .collect()
}

/// Whether there is nothing but numbers and tuples of numbers.
fn is_number_list(tokens: &TokenStream) -> bool {
    tokens.clone().into_iter().all(|token| match token {
        TokenTree::Literal(literal) => literal
            .to_string()
            .starts_with(|c: char| c.is_ascii_digit()),
        TokenTree::Punct(punct) => matches!(punct.as_char(), ',' | '-'),
        TokenTree::Group(group) => {
            group.delimiter() == Delimiter::Parenthesis && is_number_list(&group.stream())
        }
        TokenTree::Ident(_) => false,
    })
}

/// The lines of a long list of numbers, or `None` if the brackets contain anything else.
fn number_lines(tokens: &TokenStream) -> Option<Vec<String>> {
    if !is_number_list(tokens) {
        return None;
    }
    let values = split(tokens.clone(), ',');
    if values.len() < MIN_LIST_LENGTH {
        return None;
    }
    let mut lines = Vec::new();
    let mut line = String::new();
    for (value, _) in values {
        let start = line.len();
        print(value, 0, false, &mut line);
        line.push(',');
        if ends_line(&line.as_bytes()[start..], line.len()) {
            lines.push(std::mem::take(&mut line));
        } else {
            line.push(' ');
        }
    }
    if !line.is_empty() {
        lines.push(line.trim_end().to_owned());
    }
    Some(lines)
}

/// Prints tokens similar to rustfmt. With `wrap`, brackets that do not fit on their line get one
/// line per element.
fn print(
    tokens: impl IntoIterator<Item = TokenTree>,
    indent: usize,
    wrap: bool,
    output: &mut String,
) {
    let mut space = false;
    for token in tokens {
        match token {
            TokenTree::Group(group) => {
                if output.ends_with('!') || space {
                    let padded = group.delimiter() == Delimiter::Brace;
                    output.push_str(if padded { " " } else { "" });
                }
                print_group(&group, indent, wrap, output);
                space = true;
            }
            TokenTree::Punct(punct) => {
                let character = punct.as_char();
                if space && matches!(character, '=' | '|' | '+' | '*' | '/') {
                    output.push(' ');
                }
                output.push(character);
                space = punct.spacing() == Spacing::Alone
                    && !matches!(character, '&' | '-' | '!' | '.' | '#' | '<' | '\'')
                    && !output.ends_with("::");
                if space {
                    output.push(' ');
                    space = false;
                }
            }
            word => {
                if space {
                    output.push(' ');
                }
                output.push_str(&word.to_string());
                space = true;
            }
        }
    }
    output.truncate(output.trim_end().len());
}

fn print_group(group: &Group, indent: usize, wrap: bool, output: &mut String) {
    let (open, close) = match group.delimiter() {
        Delimiter::Parenthesis => ("(", ")"),
        Delimiter::Bracket => ("[", "]"),
        Delimiter::Brace => ("{", "}"),
        Delimiter::None => ("", ""),
    };
    let mut inline = String::new();
    print(group.stream(), indent, false, &mut inline);
    if group.delimiter() != Delimiter::Parenthesis {
        // Only a tuple needs the comma after its last element.
        inline.truncate(inline.trim_end_matches(',').len());
    }
    let column = output.len() - output.rfind('\n').map_or(0, |line_end| line_end + 1);

    // A block has statements, `[value; length]` is not a list.
    let has_semicolon = group
        .stream()
        .into_iter()
        .any(|token| matches!(token, TokenTree::Punct(punct) if punct.as_char() == ';'));
    let separator = if has_semicolon { ';' } else { ',' };
    let is_list = group.delimiter() != Delimiter::Bracket || !has_semicolon;
    output.push_str(open);
    // Leaves room for the closing brackets.
    if !wrap || !is_list || inline.is_empty() || column + inline.len() + 4 <= RUSTFMT_WIDTH {
        let padded = group.delimiter() == Delimiter::Brace && !inline.is_empty();
        output.push_str(if padded { " " } else { "" });
        output.push_str(&inline);
        output.push_str(if padded { " " } else { "" });
    } else {
        let elements = split(group.stream(), separator);
        if group.delimiter() == Delimiter::Parenthesis && elements.len() == 1 {
            print(group.stream(), indent, wrap, output);
        } else {
            // `{ field: value }` can get a comma after its last field, the block `{ a::b }` and the
            // value at the end of other blocks cannot.
            let is_block = has_semicolon
                || (group.delimiter() == Delimiter::Brace
                    && !matches!(
                        &elements[0].0[..],
                        [_, TokenTree::Punct(punct), ..]
                            if punct.as_char() == ':' && punct.spacing() == Spacing::Alone
                    ));
            for (element, element_separator) in elements {
                // Nothing may follow `..rest`.
                let is_rest =
                    matches!(element.first(), Some(TokenTree::Punct(p)) if p.as_char() == '.');
                output.push('\n');
                output.push_str(&" ".repeat(indent + 4));
                print(element, indent + 4, wrap, output);
                if element_separator.is_some() || !(is_block || is_rest) {
                    output.push(separator);
                }
            }
            output.push('\n');
            output.push_str(&" ".repeat(indent));
        }
    }
    output.push_str(close);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::output::format_tokens;

    fn numbers(numbers: impl Iterator<Item = u32>) -> String {
        format_tokens(quote! { const NUMBERS: &[u32] = &[#(#numbers),*]; })
    }

    #[test]
    fn keeps_every_value() {
        let bytes: Vec<u8> = (0..4000_u32).map(|i| (i * i % 251) as u8).collect();
        let spaces = [b' '; 500];
        let literals = [&bytes[..], &spaces[..]].map(proc_macro2::Literal::byte_string);
        for (literal, expected) in literals.iter().zip([&bytes[..], &spaces[..]]) {
            let code = format_tokens(quote! { const BYTES: &[u8] = #literal; });
            assert!(code.lines().all(|line| line.len() <= RUSTFMT_WIDTH));
            let item: syn::ItemConst = syn::parse_str(&code).unwrap();
            let syn::Expr::Lit(syn::ExprLit {
                lit: syn::Lit::ByteStr(value),
                ..
            }) = *item.expr
            else {
                panic!("{code}");
            };
            assert_eq!(value.value(), expected);
        }
    }

    #[test]
    fn deep_expressions_and_maps_are_broken_up() {
        let mut nested = quote! { Leaf { value: "x", tuple: (1,), block: const { &[1] } } };
        for _ in 0..30 {
            nested = quote! { Node { name: "some name", children: &[#nested, leaf()] } };
        }
        let code = format_tokens(quote! {
            const TREE: Node = #nested;
            static MAP: Map = phf::phf_map! { "a" => &Block::A, "b" => &[1, -2] };
        });
        assert!(code.contains("\n    \"a\" => &Block::A,\n    \"b\" => &[1, -2],\n"));
        assert!(code.lines().count() > 60);
        syn::parse_file(&code).unwrap();
    }

    #[test]
    fn printed_code_is_valid() {
        let long = "a string that is too long for one line of code";
        for expression in [
            quote! { Foo { first: #long, second: #long, ..BASE } },
            quote! { const { Foo::new(#long, #long, #long) } },
            quote! { { let first = #long; first.join(#long, #long) } },
        ] {
            let mut code = String::new();
            print(expression, 0, true, &mut code);
            assert!(code.contains('\n'));
            syn::parse_str::<syn::Expr>(&code).unwrap_or_else(|e| panic!("{e} in {code}"));
        }
    }

    #[test]
    fn an_insertion_is_a_small_diff() {
        let old = numbers(0..2000);
        let new = numbers((0..1000).chain([77_777]).chain(1000..2000));
        let old: std::collections::HashSet<_> = old.lines().collect();
        let changed = new.lines().filter(|line| !old.contains(line)).count();
        assert!(changed < 10, "{changed} lines changed");
    }
}
