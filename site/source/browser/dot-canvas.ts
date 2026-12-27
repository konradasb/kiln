//! A canvas with a grid of dots. Its colours come from the style sheet: `color` is that of a lit dot,
//! and `outline-color`, which is not visible, that of a dark one.

/** The part of the distance between two dots that a dot fills. */
const FILLED = 0.8;

/** Draws a picture of dots in the middle of a grid that fills the canvas. */
export class DotCanvas {
  readonly #canvas: HTMLCanvasElement;
  readonly #context: CanvasRenderingContext2D | null;
  /** The size of the picture. */
  readonly #columns: number;
  readonly #rows: number;
  #drawn: (boolean | undefined)[] = [];
  #look = "";

  constructor(canvas: HTMLCanvasElement, columns: number, rows: number) {
    this.#canvas = canvas;
    this.#context = canvas.getContext("2d");
    this.#columns = columns;
    this.#rows = rows;
  }

  /** Draws the dots that have changed. */
  draw(lit: readonly boolean[]): void {
    const context = this.#context;
    if (context === null) return;
    const { color, outlineColor } = getComputedStyle(this.#canvas);
    const box = this.#canvas.getBoundingClientRect();
    const [width, height] = [box.width, box.height].map((size) =>
      Math.round(size * window.devicePixelRatio),
    ) as [number, number];
    const look = `${color} ${outlineColor} ${width} ${height}`;
    if (look !== this.#look) {
      // A new size erases the canvas, and new colours concern every dot.
      this.#canvas.width = width;
      this.#canvas.height = height;
      this.#look = look;
      this.#drawn = [];
    }
    const down = height / this.#rows;
    // As many columns as fit on both sides, so that no dot is cut off. The rest widens the distances
    // by less than a hundredth.
    const beside = Math.max(0, Math.floor((width / down - this.#columns) / 2 + 0.01));
    const columns = this.#columns + 2 * beside;
    const across = width / columns;
    const radius = (Math.min(across, down) / 2) * FILLED;
    // One path for all dots of a colour: thousands of small ones would take several frames.
    const paths = { lit: new Path2D(), dark: new Path2D() };
    for (let index = 0; index < columns * this.#rows; index++) {
      const [column, row] = [(index % columns) - beside, Math.floor(index / columns)];
      const isInPicture = column >= 0 && column < this.#columns;
      const isLit = isInPicture && lit[row * this.#columns + column] === true;
      if (this.#drawn[index] === isLit) continue;
      this.#drawn[index] = isLit;
      const [left, top] = [(index % columns) * across, row * down];
      context.clearRect(left, top, across, down);
      const path = isLit ? paths.lit : paths.dark;
      path.moveTo(left + across / 2 + radius, top + down / 2);
      path.arc(left + across / 2, top + down / 2, radius, 0, 2 * Math.PI);
    }
    context.fillStyle = color;
    context.fill(paths.lit);
    context.fillStyle = outlineColor;
    context.fill(paths.dark);
  }
}
