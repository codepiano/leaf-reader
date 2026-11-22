const chapterNavigation = document.querySelector("body > #chapter-navigation");

document.addEventListener("keydown", (event) => {
  if (
    (event.key !== "ArrowLeft" && event.key !== "ArrowRight") ||
    event.defaultPrevented || event.isComposing || event.repeat ||
    event.altKey || event.ctrlKey || event.metaKey || event.shiftKey
  ) return;

  const target = event.target;
  if (
    target instanceof HTMLElement &&
    (target.isContentEditable || target.closest("input, textarea, select, button, summary"))
  ) return;

  const direction = event.key === "ArrowLeft" ? "prev" : "next";
  const link = chapterNavigation.querySelector(`a[rel="${direction}"]`);
  if (!link) return;

  event.preventDefault();
  link.click();
});
