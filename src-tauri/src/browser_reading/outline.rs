use super::*;

pub(super) struct Heading {
    level: u8,
    offset: usize,
    title: String,
    fragment: String,
    generated: bool,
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
    let headings = body
        .descendants()
        .filter_map(|node| {
            let level = match node.tag_name().name() {
                "h1" => 1,
                "h2" => 2,
                "h3" => 3,
                "h4" => 4,
                "h5" => 5,
                "h6" => 6,
                _ => return None,
            };
            Some((node, level))
        })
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
                },
            ))
        })
        .collect::<Vec<_>>();
    for (section, heading) in headings {
        sections[section].outline.push(heading);
    }
}

pub(super) fn attach(entries: &mut [TocEntry], sections: &[Section]) {
    // A file may begin with the preceding chapter's continuation. Its owner is
    // the last chapter boundary, even when the heading jumps to a new page.
    let mut owned: Vec<_> = entries
        .iter_mut()
        .filter(|entry| entry.chapter.is_some())
        .collect();
    owned.sort_by_key(|entry| entry.chapter);
    let mut owned = owned.into_iter().peekable();
    while let Some(entry) = owned.next() {
        let first = entry.chapter.unwrap();
        let end = owned
            .peek()
            .and_then(|next| next.chapter)
            .unwrap_or(sections.len());
        let headings: Vec<_> = (first..end)
            .flat_map(|index| {
                sections[index]
                    .outline
                    .iter()
                    .map(move |heading| (index, heading))
            })
            .collect();
        merge(&mut entry.children, &headings, &entry.id);
    }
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
