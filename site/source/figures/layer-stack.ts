//! The layers of a family of forks, as an exploded drawing. A layer that exists once for each VM is
//! cut into stripes, and a layer that the VMs share is one plate.
//!
//! There are two drawings, because the labels of the wide one would be too small on a phone. The
//! narrow one has fewer VMs and threads, and labels of the same size.

import { html, type Markup } from "../html.ts";
import { DOWNWARDS, outline, type Point, Projection, round, SIDEWAYS } from "./projection.ts";

/** The layers, by the number that they have in the drawing and in its key. */
export const LAYERS = [
  "guest",
  "process",
  "filters",
  "jail",
  "memory",
  "kernel",
  "processor",
] as const;

/** A layer of the drawing. */
export type Layer = (typeof LAYERS)[number];

/** The measures of a drawing, in the units of its coordinate system. */
interface Shape {
  name: "wide" | "narrow" | "readme";
  /** The size of a plate along the stripes, and across them. */
  length: number;
  depth: number;
  /** The names of the VMs, from the front to the back. */
  vms: readonly string[];
  /** The threads at the front of the first process. */
  threads: readonly string[];
  /** The labels of the parts of the kernel. */
  kernel: readonly string[];
  /** The label of the processor. */
  processor: string;
  /** The height at which each solid layer starts, and its thickness. */
  levels: Record<"guest" | "process" | "memory" | "kernel" | "processor", [number, number]>;
  /** The number of pages along a plate, and across each stripe. */
  pages: [number, number];
  text: number;
}

/** The part of the depth of a stripe that is a gap to the next one. */
const GAP = 0.2;

/** The distance between the frame of the jail and what it contains. */
const FRAME = 13;

/** The space around the drawing. */
const MARGIN = 26;

/** The measures of each drawing, without the names of the VMs. */
const SHAPES: Record<Shape["name"], Omit<Shape, "name" | "vms">> = {
  wide: {
    length: 540,
    depth: 440,
    threads: ["control", "vCPU", "vCPU", "I/O worker"],
    kernel: ["KVM", "io_uring", "tap"],
    processor: "Processor and memory",
    levels: {
      processor: [0, 38],
      kernel: [70, 46],
      memory: [206, 30],
      process: [328, 50],
      guest: [410, 50],
    },
    pages: [18, 2],
    text: 18,
  },
  narrow: {
    length: 176,
    depth: 196,
    threads: ["vCPU", "I/O"],
    kernel: ["KVM"],
    processor: "Processor",
    levels: {
      processor: [0, 34],
      kernel: [58, 36],
      memory: [150, 28],
      process: [236, 40],
      guest: [300, 38],
    },
    pages: [8, 2],
    text: 15,
  },
  readme: {
    length: 540,
    depth: 440,
    threads: ["control", "vCPU", "vCPU", "I/O worker"],
    kernel: ["KVM", "io_uring", "tap"],
    processor: "Processor and memory",
    levels: {
      processor: [0, 42],
      kernel: [62, 50],
      memory: [180, 38],
      process: [308, 54],
      guest: [384, 50],
    },
    pages: [18, 2],
    text: 22,
  },
};

/** Draws both sizes. The names of the clones follow from the name of the parent. */
export function drawLayerStack(parent: string, clones: number): Markup {
  const names = [parent, ...Array.from({ length: clones }, (_, index) => `${parent}-${index + 1}`)];
  return html`${drawLayers("wide", names)}${drawLayers("narrow", names.slice(0, 3))}`;
}

/** Draws one size, with the names of the VMs from the front to the back. */
export function drawLayers(name: Shape["name"], vms: readonly string[]): Markup {
  return draw({ name, vms, ...SHAPES[name] });
}

function draw(shape: Shape): Markup {
  const { length, depth, vms, levels, text } = shape;
  const top = levels.guest[0] + levels.guest[1] + FRAME;
  const width = SIDEWAYS * (length + depth) + 2 * MARGIN;
  const height = DOWNWARDS * (length + depth) + top + 2 * MARGIN;
  const projection = new Projection([MARGIN, MARGIN + top + DOWNWARDS * depth], text);
  const project = projection.project.bind(projection);
  const pitch = depth / (vms.length - GAP);
  const stripe = pitch * (1 - GAP);

  /** The stripes from the back to the front, so that the nearer ones cover the others. */
  const stripes = (layer: "guest" | "process") =>
    vms
      .map((_, index) =>
        projection.box("solid", [
          0,
          index * pitch,
          levels[layer][0],
          length,
          stripe,
          levels[layer][1],
        ]),
      )
      .reverse();

  const threads = spread(shape.threads, length, 10, text);
  const [processZ, processHeight] = levels.process;
  const threadTiles = (className: string, inset: number) =>
    threads.map(({ x, size }) =>
      projection.tile(
        className,
        x + inset,
        size - 2 * inset,
        processZ + 8 + inset,
        processHeight - 16 - 2 * inset,
      ),
    );
  const middle = (layer: keyof Shape["levels"]) => levels[layer][0] + levels[layer][1] / 2;

  const kernelStart = length * (shape.name === "narrow" ? 0.62 : 0.3);
  const kernelParts = spread(shape.kernel, length - kernelStart, 8, text);
  const memoryTop = levels.memory[0] + levels.memory[1];

  const grids = vms.map((_, index) =>
    projection.grid([0, index * pitch, memoryTop], [length, stripe], shape.pages),
  );

  /** The own pages of a VM lie below its stripe, where the layers above do not cover them. */
  const [pagesAlong, pagesAcross] = shape.pages;
  const page = length / pagesAlong;
  const ownPages = vms
    .map((_, index) =>
      OWN_PAGES.slice(0, shape.name === "narrow" ? 2 : 3).map(([fromEnd, across]) =>
        projection.box("own", [
          length - (fromEnd + ((index * 2) % 3)) * page,
          index * pitch + across * (stripe / pagesAcross),
          memoryTop,
          page,
          stripe / pagesAcross,
          7,
        ]),
      ),
    )
    .reverse();

  const jail = [-FRAME, -FRAME, processZ - FRAME] as const;
  const jailEnd = [length + FRAME, depth + FRAME, top] as const;
  const [jailLeft, jailTop] = project(jail[0], jail[1] + 6, jailEnd[2]);
  const edge = (...points: Point[]) => html`<path d="${outline(points, false)}"/>`;

  return html`<svg class="layer-stack ${shape.name}" viewBox="0 0 ${Math.ceil(width)} ${Math.ceil(height)}" aria-hidden="true" style="--text:${text}px">
<g class="part processor">${projection.box("solid", [0, 0, 0, length, depth, levels.processor[1]])}${projection.writeOnFront(shape.processor, 14, middle("processor"))}</g>
<g class="part kernel">${projection.box("solid", [0, 0, levels.kernel[0], length, depth, levels.kernel[1]])}${projection.writeOnFront("Host kernel", 14, middle("kernel"))}${kernelParts.map(
    ({ label, x, size }) =>
      html`${projection.tile("tile", kernelStart + x, size, levels.kernel[0] + 8, levels.kernel[1] - 16)}${projection.writeOnFront(label, kernelStart + x + size / 2, middle("kernel"), "middle")}`,
  )}</g>
<g class="part memory">${projection.box("solid", [0, 0, levels.memory[0], length, depth, levels.memory[1]])}<path class="pages" d="${grids.join("")}"/>${ownPages}${projection.writeOnFront("Shared memory", 14, middle("memory"))}</g>
<g class="part jail">${edge(
    project(jail[0], jail[1], jail[2]),
    project(jail[0], jailEnd[1], jail[2]),
    project(jailEnd[0], jailEnd[1], jail[2]),
  )}${edge(project(jail[0], jailEnd[1], jail[2]), project(jail[0], jailEnd[1], jailEnd[2]))}<text class="frame" transform="matrix(${SIDEWAYS} ${-DOWNWARDS} 0 1 ${round(jailLeft)} ${round(jailTop - 9)})">Jail</text></g>
<g class="part process">${stripes("process")}${vms.map((_, index) => projection.writeOnEnd("program", "kiln", length, index * pitch + stripe / 2, middle("process")))}${threadTiles("tile", 0)}${threads.map(({ label, x, size }) => projection.writeOnFront(label, x + size / 2, middle("process"), "middle"))}</g>
<g class="part filters">${threadTiles("filter", 0)}</g>
<g class="part guest">${stripes("guest")}${projection.writeOnFront(shape.name === "narrow" ? "Guest" : "Guest kernel and programs", 14, middle("guest"))}${vms.map((name, index) => projection.writeOnEnd("name", name, length, index * pitch + stripe / 2, middle("guest")))}</g>
<g class="part jail">${edge(
    project(jail[0], jail[1], jail[2]),
    project(jailEnd[0], jail[1], jail[2]),
    project(jailEnd[0], jailEnd[1], jail[2]),
    project(jailEnd[0], jailEnd[1], jailEnd[2]),
    project(jail[0], jailEnd[1], jailEnd[2]),
    project(jail[0], jail[1], jailEnd[2]),
    project(jail[0], jail[1], jail[2]),
  )}${edge(
    project(jail[0], jail[1], jailEnd[2]),
    project(jailEnd[0], jail[1], jailEnd[2]),
    project(jailEnd[0], jailEnd[1], jailEnd[2]),
  )}${edge(project(jailEnd[0], jail[1], jail[2]), project(jailEnd[0], jail[1], jailEnd[2]))}</g>
</svg>`;
}

/** The own pages of a VM: the distance from the end of its stripe in pages, and the row. */
const OWN_PAGES: readonly [number, number][] = [
  [1, 0],
  [2, 1],
  [4, 0],
];

/** Divides a length between labels in proportion to their widths. */
function spread(labels: readonly string[], length: number, gap: number, text: number) {
  const widths = labels.map((label) => label.length * text * 0.52 + 20);
  const total = widths.reduce((sum, width) => sum + width, 0);
  const factor = (length - gap * (labels.length + 1)) / total;
  let x = gap;
  return labels.map((label, index) => {
    const size = (widths[index] ?? 0) * factor;
    const place = { label, x, size };
    x += size + gap;
    return place;
  });
}
