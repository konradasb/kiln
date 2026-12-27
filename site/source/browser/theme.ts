//! The button that switches between light and dark mode. Without a choice, the system decides. The
//! script in the head of each page applies a stored choice before the first paint.

const button = document.querySelector<HTMLButtonElement>(".theme");
const root = document.documentElement;
const systemIsDark = window.matchMedia("(prefers-color-scheme: dark)");

function currentTheme(): string {
  return root.dataset["theme"] ?? (systemIsDark.matches ? "dark" : "light");
}

if (button !== null) {
  button.hidden = false;
  button.addEventListener("click", () => {
    const theme = currentTheme() === "dark" ? "light" : "dark";
    root.dataset["theme"] = theme;
    try {
      localStorage.setItem("theme", theme);
    } catch {
      // The choice then applies only to this page.
    }
  });
}
