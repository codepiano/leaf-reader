const chapterNavigation = document.getElementById("chapter-navigation");

document.addEventListener("keydown", (event) => {
  const key = event.key.toLowerCase();
  const space = key === " ";
  if (
    (!space && key !== "b" && key !== "n") ||
    event.defaultPrevented || event.isComposing || event.repeat ||
    event.altKey || event.ctrlKey || event.metaKey || event.shiftKey
  ) return;

  const target = event.target;
  if (
    target instanceof HTMLElement &&
    (
      target.isContentEditable ||
      target.closest("input, textarea, select, button, summary") ||
      (space && target.closest("#reading-toc"))
    )
  ) return;

  if (space) {
    const page = document.scrollingElement;
    // scrollTop can be fractional even though the heights are rounded.
    if (!page || page.scrollHeight - page.clientHeight - page.scrollTop > 1) return;
  }

  const direction = key === "b" ? "prev" : "next";
  const link = chapterNavigation.querySelector(`a[rel="${direction}"]`);
  if (!link) return;

  event.preventDefault();
  link.click();
});

const tableOfContents = document.getElementById("reading-toc");
if (tableOfContents) {
  const collapsedKey = "leaf.reading.toc-collapsed";
  try {
    tableOfContents.open = sessionStorage.getItem(collapsedKey) !== "true";
  } catch {
    // The directory remains usable when storage is unavailable.
  }

  const revealCurrentEntry = () => {
    if (!tableOfContents.open) return;
    const current = tableOfContents.querySelector("[aria-current='location']");
    if (!current?.getClientRects().length) return;

    const navigation = tableOfContents.querySelector("nav");
    const viewportTop = navigation.getBoundingClientRect().top + navigation.clientTop;
    const bounds = current.getBoundingClientRect();
    const entryCenter = bounds.top + bounds.height / 2;
    navigation.scrollTop += entryCenter - (viewportTop + navigation.clientHeight / 2);
  };

  tableOfContents.addEventListener("toggle", () => {
    try {
      sessionStorage.setItem(collapsedKey, String(!tableOfContents.open));
    } catch {
      // The native disclosure still controls the current page.
    }
    revealCurrentEntry();
  });
  window.addEventListener("resize", revealCurrentEntry);
  revealCurrentEntry();
}
