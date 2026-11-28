use super::epub;
use cssparser::{Delimiter, Parser, ParserInput, Token};
use std::{collections::HashSet, fmt::Write};

pub(super) fn from_book(book: &mut epub::Book, path: &str, source: &str) -> String {
    let Ok(doc) = epub::parse_xml(source) else {
        return String::new();
    };
    let Some(head) = doc
        .root_element()
        .children()
        .find(|node| node.has_tag_name("head"))
    else {
        return String::new();
    };
    let mut result = String::new();
    let mut remaining = 256 * 1024;
    let mut seen = HashSet::new();
    for node in head.children() {
        if node.has_tag_name("style") {
            if let Some(css) = node.text().filter(|css| css.len() as u64 <= remaining) {
                remaining -= css.len() as u64;
                append_typography(&mut result, css);
            }
        } else if node.has_tag_name("link")
            && node
                .attribute("rel")
                .is_some_and(|rel| rel.eq_ignore_ascii_case("stylesheet"))
        {
            let Some(asset) = node
                .attribute("href")
                .and_then(|href| epub::resolve(path, href).ok())
            else {
                continue;
            };
            if !asset.to_ascii_lowercase().ends_with(".css") || !seen.insert(asset.clone()) {
                continue;
            }
            if let Ok(bytes) = epub::read(&mut book.archive, &asset, remaining) {
                remaining -= bytes.len() as u64;
                if let Ok(css) = std::str::from_utf8(&bytes) {
                    append_typography(&mut result, css);
                }
            }
        }
    }
    result
}

fn append_typography(result: &mut String, css: &str) {
    let mut input = ParserInput::new(css);
    let mut sheet = Parser::new(&mut input);
    // Import only typography for simple class selectors, scoped to the book text.
    // Reconstruct rules from validated pieces rather than injecting publisher CSS.
    let delimiters = Delimiter::CurlyBracketBlock | Delimiter::Semicolon;
    while !sheet.is_exhausted() {
        let selector = sheet.parse_until_before(delimiters, |rule| {
            let start = rule.position();
            while rule.next().is_ok() {}
            Ok::<_, cssparser::ParseError<'_, ()>>(rule.slice_from(start).trim())
        });
        if !matches!(sheet.next(), Ok(Token::CurlyBracketBlock)) {
            continue;
        }
        let _ = sheet.parse_nested_block(|block| {
            let Some((selector, tag, class)) = selector.ok().and_then(|value| {
                let (tag, class) = value.split_once('.')?;
                Some((value, tag, class))
            }) else {
                return Err(block.new_custom_error(()));
            };
            if !matches!(
                tag,
                "" | "p" | "div" | "blockquote" | "figure" | "figcaption" | "aside" | "section"
            ) || class.is_empty()
                || !class
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
            {
                return Err(block.new_custom_error(()));
            }
            let mut declarations = String::new();
            while !block.is_exhausted() {
                let part = block.parse_until_after(Delimiter::Semicolon, |declaration| {
                    parse_declaration(declaration)
                });
                if let Ok((name, value)) = part {
                    write!(declarations, "{name}:{value};").unwrap();
                }
            }
            if !declarations.is_empty() {
                let blocks = if tag.is_empty() {
                    ":where(p,div,blockquote,figure,figcaption,aside,section)"
                } else {
                    ""
                };
                write!(result, "#book-text {blocks}{selector}{{{declarations}}}").unwrap();
            }
            Ok::<_, cssparser::ParseError<'_, ()>>(())
        });
    }
}

fn parse_declaration<'i>(
    declaration: &mut Parser<'i, '_>,
) -> Result<(&'i str, &'i str), cssparser::ParseError<'i, ()>> {
    let start = declaration.position();
    declaration.expect_ident()?;
    let name = declaration.slice_from(start).trim();
    if !matches!(
        name,
        "margin"
            | "margin-top"
            | "margin-bottom"
            | "margin-left"
            | "margin-right"
            | "margin-block"
            | "margin-inline"
            | "margin-inline-start"
            | "margin-inline-end"
            | "margin-block-start"
            | "margin-block-end"
            | "text-align"
            | "text-indent"
            | "line-height"
            | "font-style"
            | "font-weight"
    ) {
        return Err(declaration.new_custom_error(()));
    }
    declaration.expect_colon()?;
    let start = declaration.position();
    while !declaration.is_exhausted() {
        let safe = match declaration.next()? {
            Token::Number { value, .. } => match name {
                "line-height" => (0.0..=3.0).contains(value),
                "font-weight" => (1.0..=1000.0).contains(value),
                _ => *value == 0.0,
            },
            Token::Percentage { unit_value, .. } => {
                let max = if name == "line-height" { 3.0 } else { 0.25 };
                (0.0..=max).contains(unit_value)
            }
            Token::Dimension { value, unit, .. } => {
                (0.0..=48.0).contains(value)
                    && matches!(&**unit, "em" | "rem" | "px" | "pt" | "in" | "cm" | "mm")
                    && match &**unit {
                        "em" | "rem" | "in" => *value <= 3.0,
                        "cm" => *value <= 8.0,
                        _ => true,
                    }
            }
            Token::Ident(value) => matches!(
                &**value,
                "left"
                    | "right"
                    | "center"
                    | "justify"
                    | "start"
                    | "end"
                    | "normal"
                    | "italic"
                    | "oblique"
                    | "bold"
                    | "bolder"
                    | "lighter"
            ),
            _ => false,
        };
        if !safe {
            return Err(declaration.new_custom_error(()));
        }
    }
    let value = declaration.slice_from(start).trim();
    // Validate the serialized text too. CSS comments and escapes need no place in the output.
    if value.is_empty()
        || !value.bytes().all(|c| {
            c.is_ascii_alphanumeric()
                || c.is_ascii_whitespace()
                || matches!(c, b'.' | b'%' | b'-' | b'+')
        })
    {
        return Err(declaration.new_custom_error(()));
    }
    Ok((name, value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scopes_typography_and_ignores_untrusted_rules_and_values() {
        let mut result = String::new();
        append_typography(
            &mut result,
            r#"
            @import "outside.css";
            @media screen { .nested { margin: 1em } }
            body, .quote { margin: 1em }
            .quote { font-style: italic; background: url(outside); margin-left: .5in; color: red;
                margin-right: 2em /* </style> */; line-height: var(--untrusted);
                text-indent: -20em; font-weight: bold; }
            p.attribution { text-align: right }
        "#,
        );
        assert_eq!(result, "#book-text :where(p,div,blockquote,figure,figcaption,aside,section).quote{font-style:italic;margin-left:.5in;margin-right:2em;font-weight:bold;}#book-text p.attribution{text-align:right;}");
    }
}
