//! The drawing of the layers as an image for the README: one file for the light and the dark mode of
//! GitHub, without fonts or other files.

import { drawLayers } from "../figures/layer-stack.ts";
import { outlineTexts } from "./text-outlines.ts";

/** The path of the image in the repository. */
export const LAYERS_IMAGE = "docs/assets/layers.svg";

/** The size of the labels. It is larger than on the main page, because the image is smaller. */
const TEXT = 22;

/**
 * The colours of the light mode of the site. The jail and the edges of the processor have no surface
 * behind them, so their grey has a contrast of at least 4:1 with both backgrounds of GitHub.
 */
const STYLES = `path{stroke:#0d0c08;stroke-width:1.5;stroke-linejoin:round;fill:var(--top)}
.front{fill:var(--front,var(--top))}.end{fill:var(--end,var(--top))}
.guest{--top:#fff;--end:#eeefe9}
.process,.memory .own{--top:#e97a47;--front:#db5518;--end:#db5518}
.memory{--top:#f4f4f0;--front:#e6e7e0;--end:#d4d6cc}
.kernel{--top:#c4c6bb;--front:#b4b6aa;--end:#a0a297}
.processor{--top:#3b3d33;--front:#2a2c25;--end:#1d1e19}
.processor path{stroke:#737e8a}
.tile{fill:#fff;stroke-width:1}
.pages,.filter,.jail path{fill:none}
.pages{stroke-width:.6;opacity:.5}
.filter{stroke-width:4}
.jail path{stroke:#737e8a;stroke-width:2;stroke-dasharray:7 5}
.text path{fill:#0d0c08;stroke:none}
.processor .text path{fill:#f3f3ee}
.jail .text path{fill:#737e8a}`;

/** Returns the image. */
export function renderLayersImage(): string {
  const drawing = drawLayers("readme", ["agent", "agent-1", "agent-2", "agent-3", "agent-4"]);
  const sizeOf = (className: string) => (/name|program/.test(className) ? TEXT * 0.82 : TEXT);
  const image = outlineTexts(drawing.text, sizeOf).replace(
    /<svg [^>]*(viewBox="[^"]*")[^>]*>/,
    `<svg xmlns="http://www.w3.org/2000/svg" $1><style>${STYLES}</style>`,
  );
  return `${image}\n`;
}
