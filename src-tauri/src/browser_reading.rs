use super::*;
mod typography;

use std::{
    borrow::Cow,
    fmt::Write as _,
    ops::Range,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
use tauri_plugin_opener::OpenerExt;
use tiny_http::{Header, Method, Request, Response, Server};

#[derive(Default)]
pub struct State(Mutex<Option<Lease>>);

struct Lease(Arc<AtomicBool>);
impl Drop for Lease {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

struct BrowserView {
    sections: Vec<Section>,
    toc: Vec<TocEntry>,
}

struct Section {
    spine: usize,
    chapter: Chapter,
    range: Option<Range<usize>>,
    leading_heading: bool,
}

impl BrowserView {
    fn new(session: &mut Session, initial: usize) -> (Self, usize) {
        let mut view = Self {
            sections: Vec::new(),
            toc: session.view_toc.clone(),
        };
        let mut page = 0;
        let mut remaining = 32 * 1024 * 1024;
        let mut top_level = HashMap::<_, Vec<_>>::new();
        for entry in &session.view_toc {
            if let Some(spine) = entry.chapter {
                top_level.entry(spine).or_default().push(entry);
            }
        }
        let mut targets = Vec::with_capacity(session.view_chapters.len());
        for spine in 0..session.view_chapters.len() {
            let chapter = session.view_chapters[spine].clone();
            let first = view.sections.len();
            if spine == initial {
                page = first;
            }
            let candidates = top_level.remove(&spine).unwrap_or_default();
            // Nested TOC entries remain in-page links. Collection bounds are already explicit.
            let eligible = chapter.start_fragment.is_empty()
                && chapter.end_fragment.is_empty()
                && candidates.len() > 1;
            let source = match &mut session.book {
                SessionBook::Epub(book) | SessionBook::Kindle { book, .. } if eligible => {
                    epub::read(
                        &mut book.archive,
                        &chapter.path,
                        remaining.min(8 * 1024 * 1024),
                    )
                    .ok()
                    .and_then(|bytes| {
                        remaining -= bytes.len() as u64;
                        String::from_utf8(bytes).ok()
                    })
                }
                _ => None,
            };
            let doc = source
                .as_deref()
                .and_then(|source| epub::parse_xml(source).ok());
            let body = doc
                .as_ref()
                .and_then(|doc| doc.descendants().find(|n| n.has_tag_name("body")));
            let mut anchors = HashMap::new();
            let mut cuts = Vec::new();
            if let Some(body) = body {
                for node in body.descendants().filter(|node| node.is_element()) {
                    for anchor in node
                        .attribute("id")
                        .into_iter()
                        .chain(node.attribute("name"))
                        .chain(node.attribute(("http://www.w3.org/XML/1998/namespace", "id")))
                    {
                        anchors.entry(anchor).or_insert(node);
                    }
                }
                for entry in candidates {
                    let node = if entry.fragment.is_empty() {
                        body
                    } else if let Some(node) = anchors.get(entry.fragment.as_str()) {
                        // Calibre and other exporters often put the anchor inside the heading.
                        node.ancestors()
                            .take_while(|n| *n != body)
                            .find(|n| {
                                matches!(
                                    n.tag_name().name(),
                                    "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
                                )
                            })
                            .unwrap_or(*node)
                    } else {
                        continue;
                    };
                    let heading = matches!(
                        node.tag_name().name(),
                        "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
                    );
                    cuts.push((node.range().start, entry, heading));
                }
                cuts.sort_by_key(|(offset, _, _)| *offset);
                cuts.dedup_by_key(|(offset, _, _)| *offset);
            }
            if let Some(body) = body.filter(|_| cuts.len() > 1) {
                for (position, (offset, entry, heading)) in cuts.iter().enumerate() {
                    let start = if position == 0 {
                        body.range().start
                    } else {
                        *offset
                    };
                    let end = cuts.get(position + 1).map_or(body.range().end, |cut| cut.0);
                    view.sections.push(Section {
                        spine,
                        chapter: Chapter {
                            title: entry.title.clone(),
                            start_fragment: entry.fragment.clone(),
                            ..chapter.clone()
                        },
                        range: Some(start..end),
                        leading_heading: *heading && position > 0,
                    });
                }
            } else {
                view.sections.push(Section {
                    spine,
                    chapter,
                    range: None,
                    leading_heading: false,
                });
                cuts.clear();
            }

            let mut fragments = HashMap::new();
            if !cuts.is_empty() {
                for (anchor, node) in anchors {
                    let target = cuts
                        .partition_point(|(offset, _, _)| *offset <= node.range().start)
                        .saturating_sub(1);
                    if target > 0 {
                        fragments.insert(anchor.to_string(), first + target);
                    }
                }
            }
            targets.push((first, fragments));
        }
        fn remap(entries: &mut [TocEntry], targets: &[(usize, HashMap<String, usize>)]) {
            for entry in entries {
                if let Some((first, fragments)) = entry.chapter.and_then(|spine| targets.get(spine))
                {
                    entry.chapter = Some(fragments.get(&entry.fragment).copied().unwrap_or(*first));
                }
                remap(&mut entry.children, targets);
            }
        }
        remap(&mut view.toc, &targets);
        (view, page)
    }
}

#[tauri::command]
pub async fn open_browser_reading(
    app: tauri::AppHandle,
    token: String,
    index: usize,
) -> Result<(), String> {
    let reader = app.clone();
    let reading_token = token.clone();
    let (view, index) = tauri::async_runtime::spawn_blocking(move || {
        let state = reader.state::<ReaderState>();
        let mut active = state.session.lock().map_err(|e| e.to_string())?;
        let session = active
            .as_mut()
            .filter(|s| s.token == reading_token && index < s.view_chapters.len())
            .ok_or("当前没有可共读的章节")?;
        Ok::<_, String>(BrowserView::new(session, index))
    })
    .await
    .map_err(|e| e.to_string())??;
    let server = Server::http(("127.0.0.1", 0)).map_err(|_| "无法启动本地共读页面")?;
    let host = server.server_addr().to_string();
    let key = uuid::Uuid::new_v4().simple().to_string();
    let url = format!("http://{host}/{key}/chapter/{index}");
    let enabled = Arc::new(AtomicBool::new(true));
    let running = enabled.clone();
    let state = app.state::<State>();
    let mut lease = state.0.lock().map_err(|e| e.to_string())?;
    let reader = app.clone();
    std::thread::Builder::new()
        .name("leaf-browser-reading".into())
        .spawn(move || {
            while running.load(Ordering::Acquire) && session_exists(&reader, &token) {
                match server.recv_timeout(Duration::from_millis(300)) {
                    Ok(Some(request)) => reply(
                        request,
                        &reader.state::<ReaderState>(),
                        &host,
                        &key,
                        &token,
                        &view,
                        &running,
                    ),
                    Ok(None) => {}
                    Err(_) => break,
                }
            }
        })
        .map_err(|_| "无法启动本地共读页面")?;

    *lease = Some(Lease(enabled));
    if app.opener().open_url(&url, None::<&str>).is_err() {
        *lease = None;
        return Err("无法在浏览器中打开当前章节".into());
    }
    Ok(())
}

#[tauri::command]
pub fn stop_browser_reading(state: tauri::State<State>) -> Result<(), String> {
    *state.0.lock().map_err(|e| e.to_string())? = None;
    Ok(())
}

fn session_exists(app: &tauri::AppHandle, token: &str) -> bool {
    app.state::<ReaderState>()
        .session
        .lock()
        .is_ok_and(|active| active.as_ref().is_some_and(|s| s.token == token))
}

fn reply(
    request: Request,
    state: &ReaderState,
    host: &str,
    key: &str,
    token: &str,
    view: &BrowserView,
    running: &AtomicBool,
) {
    let header = |name: &'static str| {
        request
            .headers()
            .iter()
            .find(|h| h.field.equiv(name))
            .map(|h| h.value.as_str())
    };
    let base = format!("/{key}/");
    let route = request.url().strip_prefix(&base);
    let content = if request.method() == &Method::Get
        && header("Host") == Some(host)
        && header("Sec-Fetch-Site") != Some("cross-site")
        && running.load(Ordering::Acquire)
    {
        route.and_then(|route| content(state, token, key, route, view).ok())
    } else {
        None
    };
    let (status, bytes, mime) = match content {
        Some((bytes, mime)) => (200, bytes, mime),
        None => (
            404,
            "共读页面已关闭或章节不存在。".as_bytes().to_vec(),
            "text/plain; charset=utf-8",
        ),
    };
    let mut response = Response::from_data(bytes).with_status_code(status);
    let csp = format!(
        "default-src 'none'; script-src http://{host}/{key}/navigation.js; img-src 'self'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'"
    );
    for (name, value) in [
        ("Content-Type", mime),
        ("Cache-Control", "no-store"),
        ("Referrer-Policy", "no-referrer"),
        ("X-Content-Type-Options", "nosniff"),
        ("Content-Security-Policy", &csp),
    ] {
        response.add_header(Header::from_bytes(name, value).expect("fixed response header"));
    }
    let _ = request.respond(response);
}

fn content(
    state: &ReaderState,
    token: &str,
    key: &str,
    route: &str,
    view: &BrowserView,
) -> Result<(Vec<u8>, &'static str), String> {
    let mut active = state.session.lock().map_err(|e| e.to_string())?;
    let session = active
        .as_mut()
        .filter(|s| s.token == token)
        .ok_or("书籍已关闭")?;
    if route == "navigation.js" {
        return Ok((
            include_bytes!("../reading-navigation.js").to_vec(),
            "text/javascript; charset=utf-8",
        ));
    }
    if let Some(asset) = route.strip_prefix("image/") {
        let asset = percent_encoding::percent_decode_str(asset)
            .decode_utf8()
            .map_err(|_| "图片地址错误")?;
        let mime = text_book::image_mime(&asset).ok_or("仅提供书内图片")?;
        if asset
            .split('/')
            .any(|p| p.is_empty() || p == "." || p == "..")
            || asset.contains(['\\', ':', '\0'])
        {
            return Err("无效的图片路径".into());
        }
        return match &mut session.book {
            SessionBook::Epub(book) | SessionBook::Kindle { book, .. } => Ok((
                epub::read(&mut book.archive, &asset, epub::RESOURCE_LIMIT)?,
                mime,
            )),
            SessionBook::Text(book) => book.read_image(&asset),
            SessionBook::Pdf(_) | SessionBook::Comic(_) => Err("分页图书不支持共读".into()),
        };
    }
    let (route, entry) = route
        .split_once("?toc=")
        .map_or((route, None), |(route, entry)| {
            (
                route,
                percent_encoding::percent_decode_str(entry)
                    .decode_utf8()
                    .ok(),
            )
        });
    let index: usize = route
        .strip_prefix("chapter/")
        .and_then(|i| i.parse().ok())
        .ok_or("章节不存在")?;
    let section = view.sections.get(index).ok_or("章节不存在")?;
    let chapter = &section.chapter;
    let title = match &session.book {
        SessionBook::Epub(book) | SessionBook::Kindle { book, .. } => &book.title,
        SessionBook::Text(book) => &book.title,
        SessionBook::Pdf(_) | SessionBook::Comic(_) => return Err("分页图书不支持共读".into()),
    }
    .clone();
    let total = view.sections.len();
    let source = read_chapter(session, section.spine)?;
    let typography = match &mut session.book {
        SessionBook::Epub(book) | SessionBook::Kindle { book, .. } => {
            typography::from_book(book, &chapter.path, &source)
        }
        _ => String::new(),
    };
    let source = if let Some(range) = &section.range {
        source.get(range.clone()).ok_or("章节范围无效")?
    } else {
        excerpt(&source, chapter)?
    };
    let toc = render_toc(
        key,
        &view.toc,
        index,
        entry.as_deref(),
        &chapter.start_fragment,
    );
    drop(active);
    Ok((
        page(
            key,
            index..total,
            &title,
            section,
            source,
            &toc,
            &typography,
        )
        .into_bytes(),
        "text/html; charset=utf-8",
    ))
}

fn excerpt<'a>(source: &'a str, chapter: &Chapter) -> Result<&'a str, String> {
    let bounded = !chapter.start_fragment.is_empty() || !chapter.end_fragment.is_empty();
    let doc = epub::parse_xml(source).ok();
    let body = doc
        .as_ref()
        .and_then(|doc| doc.descendants().find(|n| n.has_tag_name("body")));
    let Some(body) = body else {
        return if bounded {
            Err("无法定位子书的正文边界".into())
        } else {
            Ok(source)
        };
    };
    let offset = |fragment: &str, default| {
        if fragment.is_empty() {
            return Ok(default);
        }
        body.descendants()
            .find(|n| {
                n.attribute("id") == Some(fragment)
                    || n.attribute("name") == Some(fragment)
                    || n.attribute(("http://www.w3.org/XML/1998/namespace", "id")) == Some(fragment)
            })
            .map(|node| node.range().start)
            .ok_or("无法定位子书的正文边界")
    };
    let start = offset(&chapter.start_fragment, body.range().start)?;
    let end = offset(&chapter.end_fragment, body.range().end)?;
    source
        .get(start..end)
        .ok_or_else(|| "子书的正文范围无效".into())
}

const BOOK_ANCHOR_PREFIX: &str = "book-anchor-";

fn render_toc(
    key: &str,
    tree: &[TocEntry],
    index: usize,
    requested: Option<&str>,
    start_fragment: &str,
) -> String {
    if tree.is_empty() {
        return String::new();
    }
    let entries = epub::walk_toc(tree);
    let chapter_entries = || {
        entries
            .iter()
            .copied()
            .filter(|entry| entry.chapter == Some(index))
    };
    let current = chapter_entries()
        .find(|entry| Some(entry.id.as_str()) == requested)
        .or_else(|| chapter_entries().find(|entry| entry.fragment == start_fragment))
        .or_else(|| chapter_entries().next());
    let mut expanded = HashSet::new();
    if let Some(current) = current {
        toc_ancestors(tree, &current.id, &mut expanded);
    }
    let mut html = String::from(
        r#"<aside class="reading-sidebar"><details id="reading-toc" open><summary>目录</summary><nav aria-label="本书目录">"#,
    );
    write_toc_entries(
        &mut html,
        key,
        tree,
        current.map(|entry| entry.id.as_str()),
        &expanded,
    );
    html.push_str("</nav></details></aside>");
    html
}

fn toc_ancestors<'a>(tree: &'a [TocEntry], current: &str, expanded: &mut HashSet<&'a str>) -> bool {
    tree.iter().any(|entry| {
        if entry.id == current {
            true
        } else if toc_ancestors(&entry.children, current, expanded) {
            expanded.insert(entry.id.as_str());
            true
        } else {
            false
        }
    })
}

fn write_toc_entries(
    html: &mut String,
    key: &str,
    tree: &[TocEntry],
    current: Option<&str>,
    expanded: &HashSet<&str>,
) {
    html.push_str("<ul>");
    for entry in tree {
        html.push_str("<li>");
        let title = text_book::escape(&entry.title);
        let active = if current == Some(entry.id.as_str()) {
            r#" aria-current="location""#
        } else {
            ""
        };
        let group = !entry.children.is_empty();
        if group {
            let open = if expanded.contains(entry.id.as_str()) {
                " open"
            } else {
                ""
            };
            write!(html, "<details{open}><summary{active}>{title}</summary>").unwrap();
        }
        if let Some(chapter) = entry.chapter {
            let id = text_book::encode_path(&entry.id);
            let fragment = if entry.fragment.is_empty() {
                String::new()
            } else {
                format!(
                    "#{BOOK_ANCHOR_PREFIX}{}",
                    text_book::encode_path(&entry.fragment)
                )
            };
            let active_link = if group { "" } else { active };
            write!(
                html,
                r#"<a href="/{key}/chapter/{chapter}?toc={id}{fragment}"{active_link}"#
            )
            .unwrap();
            if group {
                write!(html, r#" aria-label="从{title}开始阅读">从这里阅读"#).unwrap();
            } else {
                write!(html, ">{title}").unwrap();
            }
            html.push_str("</a>");
        } else if !group {
            write!(html, "<span>{title}</span>").unwrap();
        }
        if group {
            write_toc_entries(html, key, &entry.children, current, expanded);
            html.push_str("</details>");
        }
        html.push_str("</li>");
    }
    html.push_str("</ul>");
}

fn page(
    key: &str,
    pages: Range<usize>,
    title: &str,
    section: &Section,
    source: &str,
    toc: &str,
    typography: &str,
) -> String {
    let index = pages.start;
    let total = pages.end;
    let chapter = &section.chapter;
    let path = chapter.path.clone();
    let route = format!("/{key}/image/");
    let sanitized = ammonia::Builder::default()
        .add_generic_attributes(&["class", "id", "epub:type", "role"])
        .add_tags(&["figure", "figcaption", "section", "aside"])
        .add_tag_attributes("a", &["name"])
        .add_clean_content_tags(&["title", "iframe", "object", "template"])
        .attribute_filter(
            move |element, attribute, value| match (element, attribute) {
                ("img", "src") => {
                    let path = epub::resolve(&path, value).ok()?;
                    text_book::image_mime(&path)?;
                    Some(Cow::Owned(format!(
                        "{route}{}",
                        text_book::encode_path(&path)
                    )))
                }
                (_, "id") | ("a", "name") => {
                    Some(Cow::Owned(format!("{BOOK_ANCHOR_PREFIX}{value}")))
                }
                (_, "src" | "href") => None,
                _ => Some(Cow::Borrowed(value)),
            },
        )
        .clean(source)
        .to_string()
        .replace("<h1>", "<h2>")
        .replace("<h1 ", "<h2 ")
        .replace("</h1>", "</h2>");
    let link = |target: usize, rel: &str, shortcut: &str, label: &str| {
        format!(
            r#"<a href="/{key}/chapter/{target}" rel="{rel}" aria-keyshortcuts="{shortcut}">{label}</a>"#
        )
    };
    let prev = index
        .checked_sub(1)
        .map_or_else(String::new, |target| link(target, "prev", "B", "上一章"));
    let next = if index + 1 < total {
        link(index + 1, "next", "N Space", "下一章")
    } else {
        String::new()
    };
    let heading = text_book::escape(&chapter.title);
    // Use the publisher heading at a split point, keeping its nested anchor or inline markup.
    let mut page_heading = format!("<h1>{heading}</h1>");
    let mut body = sanitized.as_str();
    let leading = sanitized.trim_start();
    if let Some(level) = leading.strip_prefix("<h").and_then(|value| value.get(..1)) {
        if matches!(level, "2" | "3" | "4" | "5" | "6") {
            let start = &leading[3..];
            let close = format!("</h{level}>");
            if let Some((attributes, rest)) = start.split_once('>') {
                if let Some((label, remainder)) = rest.split_once(&close) {
                    if section.leading_heading || (level == "2" && label == heading) {
                        page_heading = format!("<h1{attributes}>{label}</h1>");
                        body = remainder;
                    }
                }
            }
        }
    }
    let title = text_book::escape(title);
    let number = index + 1;
    let transcript = include_str!("../reading-transcript.css");
    let directory_styles = include_str!("../reading-toc.css");
    format!(
        r#"<!doctype html><html lang="zh-CN"><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>{heading} · Leaf 共读</title>
<style>
:root{{color-scheme:light dark;color:#30362f;background:#f6f5f0}}
@media(prefers-color-scheme:dark){{:root{{color:#d1d8cd;background:#242925}}}}
body{{box-sizing:border-box;margin:0 auto;padding:2rem 1.5rem 3rem;max-width:48rem;font:1.125rem/1.85 "Songti SC",Georgia,serif;overflow-wrap:anywhere}}
body>header,nav,small{{font:0.9rem/1.5 system-ui,sans-serif}}
body>header{{border-bottom:1px solid currentColor;padding-bottom:.75rem}}
img{{max-width:100%;height:auto}} pre,table{{overflow:auto;max-width:100%}}
#chapter-navigation{{display:flex;gap:1rem;justify-content:space-between;align-items:center;border-top:1px solid currentColor;padding-top:1rem}}
nav a{{color:inherit}} {transcript}
{directory_styles}
#book-text :is(blockquote,[epub\:type~="epigraph"],[role="doc-epigraph"]):not(:is(blockquote,[epub\:type~="epigraph"],[role="doc-epigraph"]) *){{margin:1.5em 0;padding-inline-start:1em;border-inline-start:2px solid currentColor}}
#book-text :is(blockquote,[epub\:type~="epigraph"],[role="doc-epigraph"]) p{{margin-block:.55em}}
{typography}
</style>
<header>{title} · Leaf 共读</header>
<div class="reading-layout">
{toc}
<div class="reading-content">
<main><article aria-label="{heading}">{page_heading}<div id="book-text">{body}</div></article></main>
<nav id="chapter-navigation" aria-label="章节导航">{prev}<span>第 {number} / {total} 章</span>{next}</nav>
</div>
</div>
<script src="/{key}/navigation.js"></script>
</html>"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn content(
        state: &ReaderState,
        token: &str,
        key: &str,
        route: &str,
    ) -> Result<(Vec<u8>, &'static str), String> {
        let (view, _) = BrowserView::new(
            state.session.lock().unwrap().as_mut().ok_or("书籍已关闭")?,
            0,
        );
        super::content(state, token, key, route, &view)
    }

    #[test]
    fn coreading_only_serves_requested_section_and_resolves_book_images() {
        let dir = std::env::temp_dir().join(format!("leaf-coreading-{}", super::super::token()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("Book.md");
        fs::write(
            &file,
            "前言段落。\n\n# 第一章\n\n月光正文。 ![图](plate.png)\n\n# 第二章\n\n白鹭正文。",
        )
        .unwrap();
        fs::write(dir.join("plate.png"), b"test raster bytes").unwrap();
        let state = ReaderState {
            session: Mutex::new(None),
            library: Mutex::new(Library::default()),
            storage: dir.join("library.json"),
        };
        let book = open_path(&state, &file).unwrap();
        let token = &book.token;
        let first =
            String::from_utf8(content(&state, token, "key", "chapter/1").unwrap().0).unwrap();
        assert!(first.contains("月光正文"));
        assert!(!first.contains("前言段落"));
        assert!(!first.contains("白鹭正文"));
        assert!(first.contains(r#"href="/key/chapter/2" rel="next" aria-keyshortcuts="N Space""#));
        assert!(first.contains(r#"href="/key/chapter/0" rel="prev" aria-keyshortcuts="B""#));
        assert!(first.contains(r#"<script src="/key/navigation.js"></script>"#));
        assert_eq!(
            content(&state, token, "key", "navigation.js").unwrap().1,
            "text/javascript; charset=utf-8"
        );
        assert!(first.contains(r#"src="/key/image/images/plate%2Epng""#));
        assert_eq!(
            content(&state, token, "key", "image/images/plate%2Epng")
                .unwrap()
                .1,
            "image/png"
        );
        assert!(content(&state, token, "key", "image/images/%2e%2e/plate%2Epng").is_err());
        let second =
            String::from_utf8(content(&state, token, "key", "chapter/2").unwrap().0).unwrap();
        assert!(second.contains("白鹭正文"));
        assert!(!second.contains("月光正文"));
        *state.session.lock().unwrap() = None;
        assert!(content(&state, token, "key", "chapter/2").is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn coreading_directory_reveals_the_selected_section_and_its_peers() {
        let dir = tempfile::tempdir().unwrap();
        let state = ReaderState {
            session: Mutex::new(None),
            library: Mutex::new(Library::default()),
            storage: dir.path().join("library.json"),
        };
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/anthology.epub");
        let book = open_path(&state, &fixture).unwrap();
        let html = String::from_utf8(
            content(&state, &book.token, "key", "chapter/2?toc=toc-0-1-1")
                .unwrap()
                .0,
        )
        .unwrap();
        assert!(html.contains(r#"<details id="reading-toc" open><summary>目录</summary>"#));
        assert!(html.contains("<details open><summary>三册随笔合集</summary>"));
        assert!(html.contains("<details open><summary>第二本：散步</summary>"));
        assert!(html.contains("<details><summary>第一本：窗边</summary>"));
        assert!(html.contains("<details><summary>第三本：夜读</summary>"));
        assert!(html.contains(r#"href="/key/chapter/2?toc=toc%2D0%2D1%2D1#book-anchor-b2" aria-current="location">午后的光"#));
        assert!(html.contains(r#"id="book-anchor-b2""#));
        assert_eq!(html.matches(r#" aria-current="location">"#).count(), 1);
        let first =
            String::from_utf8(content(&state, &book.token, "key", "chapter/1").unwrap().0).unwrap();
        assert!(first.contains(r#"<h1 id="book-anchor-a">窗边的一小时</h1>"#));
        assert!(!first.contains(">窗边的一小时</h2>"));
    }

    #[test]
    fn coreading_splits_top_level_toc_targets_and_preserves_epigraph_typography() {
        use std::io::Write as _;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("Book.epub");
        let mut zip = zip::ZipWriter::new(fs::File::create(&file).unwrap());
        for (name, source) in [
            (
                "META-INF/container.xml",
                r#"<container><rootfile full-path="book.opf"/></container>"#,
            ),
            (
                "book.opf",
                r#"<package><metadata><title>Book</title></metadata><manifest>
              <item id="toc" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
              <item id="first" href="text/first.xhtml" media-type="application/xhtml+xml"/>
              <item id="last" href="text/last.xhtml" media-type="application/xhtml+xml"/>
              <item id="css" href="styles/book.css" media-type="text/css"/>
              </manifest><spine><itemref idref="first"/><itemref idref="last"/></spine></package>"#,
            ),
            (
                "nav.xhtml",
                r#"<html><body><nav role="doc-toc"><ol>
              <li><a href="text/first.xhtml#one">First chapter</a></li>
              <li><a href="text/first.xhtml#two">Second chapter</a><ol>
                <li><a href="text/first.xhtml#part">Subsection</a></li>
              </ol></li>
              <li><a href="text/last.xhtml">Last chapter</a></li>
              </ol></nav></body></html>"#,
            ),
            (
                "text/first.xhtml",
                r#"<html xmlns:epub="http://www.idpf.org/2007/ops"><head>
              <link rel="stylesheet" href="../styles/book.css" />
              </head><body><h2 id="one">First chapter</h2><p>First paragraph.</p>
              <h2><a id="two"></a><span>Chapter two</span></h2>
              <p class="verse">One short line.</p><p class="verse">Another short line.</p>
              <aside epub:type="epigraph"><blockquote>Quoted words.</blockquote></aside>
              <h3 id="part">Subsection</h3><p>Second paragraph.</p></body></html>"#,
            ),
            (
                "text/last.xhtml",
                "<html><body><p>Last paragraph.</p></body></html>",
            ),
            (
                "styles/book.css",
                ".verse { margin-left: .5in; line-height: 120%; background: url(example.png) }",
            ),
        ] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(source.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        let state = ReaderState {
            session: Mutex::new(None),
            library: Mutex::new(Library::default()),
            storage: dir.path().join("library.json"),
        };
        let book = open_path(&state, &file).unwrap();
        let (view, initial) = BrowserView::new(state.session.lock().unwrap().as_mut().unwrap(), 1);
        assert_eq!(book.chapters.len(), 2);
        assert_eq!(view.sections.len(), 3);
        assert_eq!(initial, 2);
        let read = |route| {
            String::from_utf8(
                super::content(&state, &book.token, "key", route, &view)
                    .unwrap()
                    .0,
            )
            .unwrap()
        };
        let first = read("chapter/0");
        assert!(first.contains("First paragraph."));
        assert!(!first.contains("Second paragraph."));
        assert!(first.contains(r#"href="/key/chapter/1" rel="next""#));

        let second = read("chapter/1");
        assert!(!second.contains("First paragraph."));
        assert!(second.contains(r#"<h1><a id="book-anchor-two" rel="noopener noreferrer"></a><span>Chapter two</span></h1>"#));
        assert!(second.contains(
            r#"<aside epub:type="epigraph"><blockquote>Quoted words.</blockquote></aside>"#
        ));
        assert!(second.contains(r#"<h3 id="book-anchor-part">Subsection</h3>"#));
        assert!(second.contains(r##"href="/key/chapter/1?toc=toc%2D1%2D0#book-anchor-part""##));
        assert!(second.contains("#book-text :where(p,div,blockquote,figure,figcaption,aside,section).verse{margin-left:.5in;line-height:120%;}"));
        assert!(!second.contains("example.png"));
        assert!(read("chapter/2").contains("Last paragraph."));
    }

    #[test]
    fn excerpt_cuts_at_child_book_boundaries_and_sanitizes_active_content() {
        let chapter = Chapter {
            title: "Child".into(),
            path: "OEBPS/one.xhtml".into(),
            start_fragment: "start".into(),
            end_fragment: "stop".into(),
        };
        let source = r#"<html><head><title>metadata</title></head><body>before<div><p id="start">keep</p><script>hide-me</script><img src="../pic.jpg" onerror="handler()"/><img src="https://example.invalid/leak.png"/><p id="stop">after</p></div></body></html>"#;
        let html = page(
            "key",
            0..1,
            "Root",
            &Section {
                spine: 0,
                chapter: chapter.clone(),
                range: None,
                leading_heading: false,
            },
            excerpt(source, &chapter).unwrap(),
            "",
            "",
        );
        assert!(html.contains("keep"));
        assert!(html.contains("/key/image/pic%2Ejpg"));
        for excluded in [
            "metadata",
            "before",
            "hide-me",
            "handler()",
            "example.invalid",
            "after",
        ] {
            assert!(!html.contains(excluded), "unexpected {excluded}");
        }
    }
}
