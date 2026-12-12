import { type Book, type Toc, isFrontmatter, escapeHTML as esc } from "./types";
export const walkToc = (nodes: Toc[]): Toc[] =>
  nodes.flatMap((n) => [n, ...walkToc(n.children)]);
export class TocTree {
  private collapsed = new Set<string>();
  private key = "";
  private selected?: HTMLElement;
  constructor(
    private el: HTMLElement,
    private count: HTMLElement,
  ) {
    el.addEventListener(
      "toggle",
      (e) => {
        const d = e.target as HTMLDetailsElement;
        if (d.tagName !== "DETAILS" || !d.dataset.node) return;
        if (d.open) this.collapsed.delete(d.dataset.node);
        else this.collapsed.add(d.dataset.node);
        localStorage.setItem(this.key, JSON.stringify([...this.collapsed]));
      },
      true,
    );
  }
  render(
    book: Book,
    navigate: (chapter: number, fraction?: number, fragment?: string) => void,
    openPart: (id: string) => void,
  ) {
    this.selected = undefined;
    this.key = `leaf.toc.${book.id}`;
    try {
      this.collapsed = new Set(
        JSON.parse(localStorage.getItem(this.key) || "[]"),
      );
    } catch {
      this.collapsed = new Set();
    }
    const flat = walkToc(book.toc);
    const indices = new Map(flat.map((node, index) => [node, index]));
    let roots = book.toc;
    const readingPart = book.collection.enabled && book.part_id;
    if (readingPart) {
      while (roots.length === 1 && roots[0].children.length) {
        const n = roots[0];
        roots = n.children;
        if (n.title === book.title) break;
      }
    } else if (
      roots.length === 1 &&
      roots[0].title === book.title &&
      roots[0].children.length
    ) {
      roots = roots[0].children;
    }
    if (book.pdf_size !== undefined && !roots.length) {
      this.count.textContent = "0 项";
      this.el.innerHTML = '<p class="field-hint">此 PDF 没有内嵌目录，可用页码跳转。</p>';
      return;
    }
    this.count.textContent = `${walkToc(roots).length} 项`;
    const ordinal = (number: number) =>
      `<span class="toc-ordinal" aria-hidden="true">${String(number).padStart(2, "0")}</span>`;
    const disclosure = (
      id: string,
      title: string,
      body: string,
      classes = "",
      number?: number,
      link = "",
    ) => {
      const label = esc(title);
      const toggle = link
        ? `aria-label="展开或收起《${label}》的子目录"`
        : `title="${label}"`;
      const caption = link ? "" :
        `${number === undefined ? "" : ordinal(number)}<span class="toc-title">${label}</span>`;
      const details = `<details class="toc-group ${classes}" data-node="${esc(id)}" ${this.collapsed.has(id) ? "" : "open"}><summary ${toggle}><span class="toc-chevron" aria-hidden="true">›</span>${caption}</summary><div class="toc-children">${body}</div></details>`;
      return link ? `<div class="toc-branch">${link}${details}</div>` : details;
    };
    let number = 0;
    const nodes = (tree: Toc[]): string =>
      tree
        .map((n) => {
          const position = ++number;
          const title = esc(n.title);
          const group = n.children.length > 0;
          const jump =
            n.chapter !== null
              ? `<button class="toc-item" data-chapter="${n.chapter}" data-toc="${indices.get(n)}" title="${title}">${ordinal(position)}<span class="toc-title">${title}</span></button>`
              : "";
          return group
            ? disclosure(n.id, n.title, nodes(n.children), "", position, jump)
            : jump ||
                `<div class="toc-label" title="${title}">${ordinal(position)}<span class="toc-title">${title}</span></div>`;
        })
        .join("");
    if (readingPart) {
      this.el.innerHTML = disclosure(
        "root",
        book.source_title,
        book.collection.parts
          .map((p) =>
            disclosure(
              `part-${p.id}`,
              isFrontmatter(p) ? `${p.title} · 附加内容` : p.title,
              `<button class="toc-part-open" data-part="${esc(p.id)}">${p.id === book.part_id ? "继续阅读" : isFrontmatter(p) ? "查看内容" : "打开此书"}</button>` +
                (p.id === book.part_id ? nodes(roots) : ""),
              p.id === book.part_id ? "current-part" : "",
            ),
          )
          .join(""),
      );
    } else {
      this.el.innerHTML = disclosure(
        "root",
        book.source_title || book.title,
        nodes(roots),
      );
    }
    this.el.querySelectorAll<HTMLElement>("[data-toc]").forEach(
      (b) =>
        (b.onclick = () => {
          const n = flat[Number(b.dataset.toc)];
          if (n.chapter !== null) {
            this.selected = b;
            navigate(n.chapter, 0, n.fragment);
          }
        }),
    );
    this.el
      .querySelectorAll<HTMLElement>("[data-part]")
      .forEach((b) => (b.onclick = () => openPart(b.dataset.part!)));
  }
  active(chapter: number, reveal = false) {
    const items = this.el.querySelectorAll<HTMLElement>("[data-chapter]");
    if (this.selected?.dataset.chapter !== String(chapter)) {
      this.selected = Array.from(items).find((b) => Number(b.dataset.chapter) === chapter);
    }
    items.forEach((b) => {
      const active = b === this.selected;
      b.classList.toggle("active", active);
      if (active) b.setAttribute("aria-current", "true");
      else b.removeAttribute("aria-current");
      if (active && reveal) {
        let p = b.parentElement;
        while (p && p !== this.el) {
          if (p instanceof HTMLDetailsElement) p.open = true;
          p = p.parentElement;
        }
      }
    });
  }
}
