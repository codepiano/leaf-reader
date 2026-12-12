use super::*;

pub(super) struct Heading {
    level: u8,
    offset: usize,
    title: String,
    fragment: String,
    generated: bool,
    opens_document: bool,
}

pub(super) fn collect(
    body: roxmltree::Node<'_, '_>,
    sections: &mut [Section],
    chapter_starts: &HashSet<usize>,
    mut identifiers: HashSet<String>,
) {
    let ranges: Vec<_> = sections
        .iter()
        .enumerate()
        .filter_map(|(index, section)| {
            section
                .range
                .clone()
                .or_else(|| range_in_body(body, &section.chapter).ok())
                .map(|range| (range, index))
        })
        .collect();
    let opening_heading = body
        .descendants()
        .find(|node| {
            node.is_text() && node.text().is_some_and(|text| !text.trim().is_empty())
                || matches!(node.tag_name().name(), "img" | "svg" | "math" | "table")
        })
        .and_then(|node| node.ancestors().find(|node| heading_level(*node).is_some()));
    let headings = body
        .descendants()
        .filter_map(|node| heading_level(node).map(|level| (node, level)))
        .enumerate()
        .filter_map(|(ordinal, (node, level))| {
            let position = node.range().start;
            let index = ranges
                .partition_point(|(range, _)| range.start <= position)
                .checked_sub(1)?;
            let (range, section) = &ranges[index];
            if !range.contains(&position)
                || node.range().end > range.end
                || chapter_starts.contains(&position)
                || node.ancestors().any(|parent| {
                    matches!(
                        parent.tag_name().name(),
                        "nav" | "script" | "style" | "template" | "iframe" | "object"
                    )
                })
            {
                return None;
            }
            let text: String = node
                .descendants()
                .filter(|child| child.is_text())
                .filter_map(|child| child.text())
                .collect();
            let title = text.split_whitespace().collect::<Vec<_>>().join(" ");
            if title.is_empty() || title == sections[*section].chapter.title {
                return None;
            }
            let existing = node.descendants().find_map(|child| {
                child
                    .attribute("id")
                    .or_else(|| {
                        child
                            .has_tag_name("a")
                            .then(|| child.attribute("name"))
                            .flatten()
                    })
                    .filter(|id| !id.is_empty())
            });
            let fragment = if let Some(id) = existing {
                id.to_string()
            } else {
                let mut id = format!("leaf-heading-{ordinal}");
                while !identifiers.insert(id.clone()) {
                    id.push('-');
                }
                id
            };
            Some((
                *section,
                Heading {
                    level,
                    offset: position - range.start,
                    title,
                    fragment,
                    generated: existing.is_none(),
                    opens_document: opening_heading == Some(node),
                },
            ))
        })
        .collect::<Vec<_>>();
    for (section, heading) in headings {
        sections[section].outline.push(heading);
    }
}

fn heading_level(node: roxmltree::Node<'_, '_>) -> Option<u8> {
    match node.tag_name().name() {
        "h1" => Some(1),
        "h2" => Some(2),
        "h3" => Some(3),
        "h4" => Some(4),
        "h5" => Some(5),
        "h6" => Some(6),
        _ => None,
    }
}

pub(super) fn attach(entries: &mut [TocEntry], sections: &[Section]) -> HashMap<usize, String> {
    // Every authored chapter starts a new range, including chapters inside a collection.
    // Keep the first entry on each page as its owner. Other links on that page
    // retain their authored hierarchy when merging headings.
    let mut owners = vec![None; sections.len()];
    for entry in epub::walk_toc(entries) {
        if let Some(page) = entry.chapter {
            owners[page].get_or_insert(entry);
        }
    }

    let mut headings = HashMap::<_, Vec<_>>::new();
    let mut continuations = HashMap::new();
    let mut owner = None;
    for (page, (section, start)) in sections.iter().zip(owners).enumerate() {
        owner = start.or(owner);
        let Some(entry) = owner else { continue };
        let outline = headings.entry(entry.id.clone()).or_default();
        for heading in &section.outline {
            if start.is_some() {
                // A whole-file TOC link can label its opening heading differently.
                if (entry.fragment.is_empty() && heading.opens_document)
                    || entry.fragment == heading.fragment
                {
                    continue;
                }
            } else if heading.opens_document
                && heading
                    .title
                    .split_whitespace()
                    .eq(entry.title.split_whitespace())
            {
                // An EPUB can put the preamble and its heading in separate spine files.
                // Keep the authored link to the preamble and select it on both pages.
                continuations.insert(page, entry.id.clone());
            }
            outline.push((page, heading));
        }
    }

    fn attach_children(
        entries: &mut [TocEntry],
        headings: &HashMap<String, Vec<(usize, &Heading)>>,
        continuations: &HashMap<usize, String>,
    ) {
        for entry in entries {
            attach_children(&mut entry.children, headings, continuations);
            if let Some(outline) = headings.get(&entry.id) {
                // A repeated chapter heading ends the preamble's heading hierarchy.
                for group in outline
                    .split(|(page, heading)| {
                        heading.opens_document && continuations.contains_key(page)
                    })
                    .filter(|group| !group.is_empty())
                {
                    merge(&mut entry.children, group, &entry.id);
                }
            }
        }
    }
    attach_children(entries, &headings, &continuations);
    continuations
}

fn merge(entries: &mut Vec<TocEntry>, mut headings: &[(usize, &Heading)], owner: &str) {
    let authored: HashMap<_, _> = entries
        .iter()
        .enumerate()
        .filter_map(|(index, item)| {
            item.chapter
                .map(|page| ((page, item.fragment.clone()), index))
        })
        .collect();
    while let Some((&(page, heading), rest)) = headings.split_first() {
        let end = rest
            .iter()
            .position(|(_, next)| next.level <= heading.level)
            .unwrap_or(rest.len());
        let (children, remaining) = rest.split_at(end);
        headings = remaining;
        let existing = authored.get(&(page, heading.fragment.clone())).copied();
        let entry = if let Some(index) = existing {
            &mut entries[index]
        } else {
            entries.push(TocEntry {
                id: format!("{owner}-heading-{page}-{}", heading.fragment),
                title: heading.title.clone(),
                chapter: Some(page),
                fragment: heading.fragment.clone(),
                children: Vec::new(),
            });
            entries.last_mut().unwrap()
        };
        merge(&mut entry.children, children, owner);
    }
}

pub(super) fn with_anchors<'a>(source: &'a str, headings: &[Heading]) -> Cow<'a, str> {
    let mut output = String::new();
    let mut previous = 0;
    for heading in headings.iter().filter(|heading| heading.generated) {
        let Some(before) = source.get(previous..heading.offset) else {
            return Cow::Borrowed(source);
        };
        output.push_str(before);
        write!(output, "<span id=\"{}\"></span>", heading.fragment).unwrap();
        previous = heading.offset;
    }
    if output.is_empty() {
        Cow::Borrowed(source)
    } else {
        output.push_str(&source[previous..]);
        Cow::Owned(output)
    }
}
