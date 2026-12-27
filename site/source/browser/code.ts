//! Copy buttons for code, and the language of examples.

/** The time for which a button confirms the copy. */
const CONFIRMATION_MS = 1500;

/** Returns the text to copy: of a console session only the commands, and otherwise everything. */
function copyableText(code: Element): string {
  const commands = [...code.querySelectorAll(".command")].map((command) => command.textContent);
  return (commands.length > 0 ? commands.join("\n") : (code.textContent ?? "")).trimEnd();
}

for (const block of document.querySelectorAll(".code")) {
  const code = block.querySelector("code");
  if (code === null || navigator.clipboard === undefined) continue;
  const button = document.createElement("button");
  button.type = "button";
  button.className = "copy";
  button.textContent = "Copy";
  button.addEventListener("click", async () => {
    try {
      await navigator.clipboard.writeText(copyableText(code));
      button.textContent = "Copied";
    } catch {
      // The browser or its user can refuse the access to the clipboard.
      button.textContent = "Copy refused";
    }
    setTimeout(() => {
      button.textContent = "Copy";
    }, CONFIRMATION_MS);
  });
  block.append(button);
}

// A reader of the SDK guide chooses a language once, and not again for every example.
const LANGUAGE_KEY = "language";
const languages = document.querySelectorAll<HTMLInputElement>(".languages input");

function selectLanguage(language: string | null): void {
  for (const input of languages) if (input.value === language) input.checked = true;
}

try {
  selectLanguage(localStorage.getItem(LANGUAGE_KEY));
} catch {
  // Without storage, each page starts with the first language.
}
for (const input of languages) {
  input.addEventListener("change", () => {
    // The page would jump, because the examples above have other heights in the new language.
    const top = input.parentElement?.getBoundingClientRect().top ?? 0;
    selectLanguage(input.value);
    makeWideRegionsFocusable();
    window.scrollBy(0, (input.parentElement?.getBoundingClientRect().top ?? 0) - top);
    try {
      localStorage.setItem(LANGUAGE_KEY, input.value);
    } catch {
      // The choice then applies only to this page.
    }
  });
}

// A reader without a mouse can scroll only a region that receives the focus.
function makeWideRegionsFocusable(): void {
  for (const region of document.querySelectorAll<HTMLElement>(".table, .diagram, pre")) {
    if (region.scrollWidth > region.clientWidth) region.tabIndex = 0;
    else region.removeAttribute("tabindex");
  }
}

document.fonts.ready.then(makeWideRegionsFocusable);
addEventListener("resize", makeWideRegionsFocusable);
