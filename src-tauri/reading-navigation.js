const chapterNavigation = document.querySelector("body > #chapter-navigation");

document.addEventListener("keydown", (event) => {
  const key = event.key.toLowerCase();
  if (
    (key !== "b" && key !== "n") ||
    event.defaultPrevented || event.isComposing || event.repeat ||
    event.altKey || event.ctrlKey || event.metaKey || event.shiftKey
  ) return;

  const target = event.target;
  if (
    target instanceof HTMLElement &&
    (target.isContentEditable || target.closest("input, textarea, select, button, summary"))
  ) return;

  const direction = key === "b" ? "prev" : "next";
  const link = chapterNavigation.querySelector(`a[rel="${direction}"]`);
  if (!link) return;

  event.preventDefault();
  link.click();
});
