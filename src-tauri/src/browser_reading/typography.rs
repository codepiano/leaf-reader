use super::epub;
use cssparser::{Delimiter, Parser, ParserInput, Token};
use std::{borrow::Cow, collections::HashSet, fmt::Write};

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
                "" | "img"
                    | "p"
                    | "div"
                    | "blockquote"
                    | "figure"
                    | "figcaption"
                    | "aside"
                    | "section"
            ) || class.is_empty()
                || !class
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
            {
                return Err(block.new_custom_error(()));
            }
            let mut declarations = String::new();
            let mut images = String::new();
            let mut image_rule = tag == "img";
            let mut accents = String::new();
            while !block.is_exhausted() {
                let part = block.parse_until_after(Delimiter::Semicolon, |declaration| {
                    parse_declaration(declaration)
                });
                if let Ok((name, value)) = part {
                    // A bare class can be shared by paragraphs and images. Never
                    // let a publisher float or resize the text container.
                    let image_only =
                        matches!(name, "width" | "float" | "height" | "vertical-align")
                            || (name == "padding-left" && value.ends_with('%'));
                    if (tag.is_empty() || tag == "img")
                        && (image_only || name.starts_with("margin") || name.starts_with("padding"))
                    {
                        image_rule |= image_only;
                        write!(images, "{name}:{value};").unwrap();
                    }
                    if tag != "img" && !image_only {
                        write!(declarations, "{name}:{value};").unwrap();
                        if tag.is_empty() && name == "color" {
                            write!(accents, "{name}:{value};").unwrap();
                        }
                    }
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
            if image_rule && !images.is_empty() {
                write!(result, "#book-text img.{class}{{{images}}}").unwrap();
            }
            if !accents.is_empty() {
                write!(
                    result,
                    "#book-text :where(b,strong,span).{class}{{{accents}}}"
                )
                .unwrap();
            }
            Ok::<_, cssparser::ParseError<'_, ()>>(())
        });
    }
}

// Only opaque RGB colours. Keep light paper and dark ink legible in both themes.
fn paint<'i>(
    name: &str,
    input: &mut Parser<'i, '_>,
) -> Result<String, cssparser::ParseError<'i, ()>> {
    let (r, g, b) = match input.next()? {
        Token::Hash(hex) | Token::IDHash(hex) => {
            let Ok((r, g, b, 1.0)) = cssparser::color::parse_hash_color(hex.as_bytes()) else {
                return Err(input.new_custom_error(()));
            };
            (r, g, b)
        }
        Token::Function(function) if function.eq_ignore_ascii_case("rgb") => input
            .parse_nested_block(|args| {
                let mut rgb = [0u8; 3];
                for (i, channel) in rgb.iter_mut().enumerate() {
                    if i > 0 {
                        args.expect_comma()?;
                    }
                    *channel = args
                        .expect_integer()?
                        .try_into()
                        .map_err(|_| args.new_custom_error(()))?;
                }
                Ok((rgb[0], rgb[1], rgb[2]))
            })?,
        _ => return Err(input.new_custom_error(())),
    };
    input.expect_exhausted()?;
    let color = format!("#{r:02x}{g:02x}{b:02x}");
    let luma = (299 * u32::from(r) + 587 * u32::from(g) + 114 * u32::from(b)) / 1000;
    match name {
        "background-color" if luma >= 215 => Ok(format!("light-dark({color},#303732)")),
        "color" if luma <= 130 => Ok(format!(
            "light-dark({color},color-mix(in srgb,{color} 20%,#f3f6ee))"
        )),
        _ => Err(input.new_custom_error(())),
    }
}

fn parse_declaration<'i>(
    declaration: &mut Parser<'i, '_>,
) -> Result<(&'i str, Cow<'i, str>), cssparser::ParseError<'i, ()>> {
    let start = declaration.position();
    declaration.expect_ident()?;
    let name = declaration.slice_from(start).trim();
    if !matches!(
        name,
        "color"
            | "background-color"
            | "border"
            | "border-left"
            | "border-right"
            | "border-top"
            | "border-bottom"
            | "padding"
            | "padding-top"
            | "padding-bottom"
            | "padding-left"
            | "padding-right"
            | "width"
            | "height"
            | "vertical-align"
            | "float"
            | "clear"
            | "font-size"
            | "margin"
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
    if matches!(name, "color" | "background-color") {
        return Ok((name, Cow::Owned(paint(name, declaration)?)));
    }
    let start = declaration.position();
    while !declaration.is_exhausted() {
        if !safe_token(name, declaration.next()?) {
            return Err(declaration.new_custom_error(()));
        }
    }
    let value = declaration.slice_from(start).trim();
    // Validate the serialized text too. CSS comments and escapes need no place in the output.
    if value.is_empty()
        || !value.bytes().all(|c| {
            c.is_ascii_alphanumeric()
                || c.is_ascii_whitespace()
                || matches!(c, b'.' | b'%' | b'-' | b'+' | b'#')
        })
    {
        return Err(declaration.new_custom_error(()));
    }
    if name == "font-size" {
        // Nested em sizes must not grow or shrink without bound.
        return Ok((name, Cow::Owned(format!("clamp(0.9rem,{value},1.75rem)"))));
    }
    Ok((name, Cow::Borrowed(value)))
}

fn safe_token(name: &str, token: &Token<'_>) -> bool {
    match name {
        "float" => {
            matches!(token, Token::Ident(id) if matches!(&**id, "left" | "right" | "none"))
        }
        "clear" => {
            matches!(token, Token::Ident(id) if matches!(&**id, "left" | "right" | "both" | "none"))
        }
        "vertical-align" => matches!(token, Token::Ident(id)
                if matches!(&**id, "baseline" | "middle" | "text-top" | "text-bottom" | "super" | "sub")),
        "height" => match token {
            // Allow small inline markers to scale with the adjacent text.
            Token::Dimension { value, unit, .. } => {
                matches!(&**unit, "em" | "rem") && (0.5..=3.0).contains(value)
            }
            Token::Ident(id) => *id == "auto",
            _ => false,
        },
        "width" => match token {
            Token::Dimension { value, unit, .. } => match &**unit {
                "em" | "rem" => (0.5..=48.0).contains(value),
                "px" | "pt" => (8.0..=1200.0).contains(value),
                _ => false,
            },
            Token::Percentage { unit_value, .. } => (0.05..=1.0).contains(unit_value),
            Token::Ident(id) => *id == "auto",
            _ => false,
        },
        "font-size" => matches!(token, Token::Dimension { value, unit, .. }
                if matches!(&**unit, "em" | "rem") && (0.85..=1.5).contains(value)),
        border if border.starts_with("border") => match token {
            Token::Hash(hex) | Token::IDHash(hex) => {
                matches!(hex.len(), 3 | 6) && hex.bytes().all(|c| c.is_ascii_hexdigit())
            }
            Token::Ident(id) => matches!(
                &**id,
                "solid" | "dashed" | "dotted" | "double" | "currentColor" | "none"
            ),
            Token::Dimension { value, unit, .. } => match &**unit {
                "em" | "rem" => (0.0..=0.3).contains(value),
                "px" | "pt" => (0.0..=5.0).contains(value),
                _ => false,
            },
            _ => false,
        },
        _ => match token {
            Token::Number { value, .. } => match name {
                "line-height" => (0.0..=3.0).contains(value),
                "font-weight" => (1.0..=1000.0).contains(value),
                _ => *value == 0.0,
            },
            Token::Percentage { unit_value, .. } => {
                let max = match name {
                    "line-height" => 3.0,
                    "padding-left" => 0.5,
                    _ => 0.25,
                };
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
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_framed_notes_and_limits_floats_to_images() {
        let mut css = String::new();
        append_typography(
            &mut css,
            r#"
          .note { background-color: rgb(244, 244, 244); border: #369 dashed 0.09em;
                  color: #000; padding: 1em 1.5em; }
          .icon { float: right; height: auto; width: 5em; padding-left: 1em; margin: 0 0 1em }
          p.heading { clear: right; font-size: 1.125em; color: #43676b }
          img.symbol { width: 40%; height: auto }
          .term { color: #8d6449 }
        "#,
        );
        assert!(css.contains(
            ".note{background-color:light-dark(#f4f4f4,#303732);border:#369 dashed 0.09em;"
        ));
        assert!(css.contains("padding:1em 1.5em;"));
        assert!(css.contains("#book-text img.icon{float:right;height:auto;width:5em;padding-left:1em;margin:0 0 1em;}"));
        assert_eq!(css.matches("float:").count(), 1);
        assert!(css.contains("p.heading{clear:right;font-size:clamp(0.9rem,1.125em,1.75rem);color:light-dark(#43676b,"));
        assert!(css.contains("#book-text img.symbol{width:40%;height:auto;}"));
        assert!(css.contains(":where(b,strong,span).term{color:light-dark(#8d6449,"));
    }

    #[test]
    fn keeps_inline_note_icons_at_text_size_without_resizing_paragraphs() {
        let mut css = String::new();
        append_typography(
            &mut css,
            r#"
            .marker { width: 1em; height: 1em; vertical-align: text-top; }
            img.huge { height: 100em; vertical-align: -100px; }
            .emblem { width: 3em; padding-left: 45%; }
        "#,
        );
        assert_eq!(css, "#book-text img.marker{width:1em;height:1em;vertical-align:text-top;}#book-text img.emblem{width:3em;padding-left:45%;}");
    }

    #[test]
    fn rejects_unsafe_layout_colours_and_image_sources() {
        let mut css = String::new();
        append_typography(
            &mut css,
            r#"
          .note { background-color: url(https://example.invalid); border: 80em solid #333;
                  padding: -1em; color: #fff; font-size: 8em; position: fixed; float: left !important }
          .trap { color: rgb(0, 0, 0) url(x); background-color: rgb(0, 0, 0);
                  border: 1px solid #369 /* </style> */ url(x); padding: var(--bad) }
          img.bad { width: 180%; height: 70vh; float: url(x); margin: -1em }
          div.content { float: right; width: 2em; height: auto }
        "#,
        );
        assert!(css.is_empty(), "{css}");
    }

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
