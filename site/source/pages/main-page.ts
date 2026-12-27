//! The main page. Its numbers come from the benchmark files, and its commands from the README.

import { HOSTS, readHostResults } from "../benchmarks/results.ts";
import { html } from "../html.ts";
import type { Page } from "./layout.ts";
import { renderCapabilities } from "./main-page/capabilities.ts";
import { renderCloneMemory } from "./main-page/clone-memory.ts";
import { renderClosing } from "./main-page/closing.ts";
import { renderCommunity } from "./main-page/community.ts";
import { renderFirstSteps } from "./main-page/first-steps.ts";
import { renderGuestTime } from "./main-page/guest-time.ts";
import { renderHero } from "./main-page/hero.ts";
import { renderLayers } from "./main-page/layers.ts";
import { renderMeasurements } from "./main-page/measurements.ts";
import { renderOpenSource } from "./main-page/open-source.ts";
import { renderQuestions } from "./main-page/questions.ts";
import { renderThousand } from "./main-page/thousand.ts";

/** Renders the main page. */
export function renderMainPage(): Page {
  const hosts = HOSTS.map(readHostResults);
  // The numbers of the text are those of the first host, as in the README.
  const [headlineHost] = hosts;
  if (headlineHost === undefined) throw new Error("There are no benchmark results");
  const versionOfKiln = headlineHost.versions.split(",")[0] ?? "";
  return {
    path: "",
    title: "Kiln: microVMs in milliseconds, on Linux and KVM",
    description:
      "An open-source virtual machine monitor for Linux and KVM, written in Rust. It boots, restores and forks microVMs in milliseconds.",
    kind: "main",
    scripts: ["host", "thousand", "comparison", "wordmark"],
    content: html`<main id="content">
${renderHero(headlineHost, versionOfKiln)}
${renderLayers(headlineHost)}
${renderGuestTime(headlineHost)}
${renderCloneMemory(headlineHost)}
${renderThousand(headlineHost)}
${renderMeasurements(hosts)}
${renderFirstSteps()}
${renderOpenSource()}
${renderCapabilities()}
${renderQuestions(headlineHost)}
${renderCommunity()}
</main>`,
    footer: renderClosing(headlineHost),
  };
}
