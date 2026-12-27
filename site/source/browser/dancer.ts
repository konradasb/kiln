//! A dancing figure in a long coat, as dots. The figure is a set of simple shapes on a skeleton, so
//! there is no picture and no recording behind it.
//!
//! Lengths are in dots. Sides are -1 for the left and 1 for the right, as the viewer sees them.

/** A position. */
type Point = readonly [number, number];

/** A value for the left and one for the right. */
type Pair<T> = readonly [T, T];

/** The size of the grid, in dots. */
export const COLUMNS = 66;
export const ROWS = 78;

/** The length of the dance, in beats, and the time of a beat. */
export const BEATS = 32;
export const BEAT_MS = 530;

/** The skeleton at one moment. Angles are from straight down, and positive to the right. */
interface Pose {
  /** The positions of the hips and of the chest against the middle, and their tilt. */
  hips: number;
  hipTilt: number;
  chest: number;
  chestTilt: number;
  head: number;
  /** How far the body is down, because the knees are bent. */
  drop: number;
  /** The distance of each foot from the middle, and its height above the floor. */
  feet: Pair<Point>;
  /** How far each knee is beside the line from the hip to the foot. */
  knees: Pair<number>;
  /** The angles of the upper arm and of the forearm. */
  arms: Pair<Point>;
  /** The position of the hem of the coat, and how much wider than at rest it is. */
  hem: number;
  flare: number;
  /** The width of the body: 1 from the front, and less during a turn. */
  width: number;
}

const { PI, abs, cos, max, min, sin, tanh } = Math;

/** Moves between -1 and 1 in two beats, and stays a little on each side. */
const sway = (beat: number) => tanh(1.2 * sin(PI * beat)) / tanh(1.2);

/** Rises from 0 to 1 and falls again in each beat. The highest point is between two steps. */
const bounce = (beat: number) => (1 - cos(2 * PI * beat)) / 2;

/** The steps from side to side. The weight goes to one foot, and the other one follows it. */
function steps(beat: number, reach = 1): Omit<Pose, "arms"> {
  const side = sway(beat);
  const [onLeft, onRight] = [(1 - side) / 2, (1 + side) / 2];
  // A foot is in the air while the weight changes. The heel of the free foot stays up.
  const lift = (weight: number) => 7 * weight * (1 - weight) + 0.8 * (1 - weight);
  return {
    hips: 7 * reach * side,
    hipTilt: -0.2 * side,
    chest: 3.2 * reach * sway(beat - 0.16),
    chestTilt: 0.17 * sway(beat - 0.1),
    head: 4.6 * reach * sway(beat - 0.24),
    drop: 1.2 + 2.2 * (1 - bounce(beat + 0.5)),
    feet: [
      [-4 - 6.5 * onLeft, lift(onLeft)],
      [4 + 6.5 * onRight, lift(onRight)],
    ],
    // The free knee turns in, towards the leg that carries the weight.
    knees: [-1.2 * onLeft + 4.2 * onRight, 1.2 * onRight - 4.2 * onLeft],
    hem: 6.4 * reach * sway(beat - 0.27),
    flare: 0,
    width: 1,
  };
}

/** Both arms swing low from side to side, a little later than the hips. */
function swingArms(beat: number): Pose {
  const swing = sway(beat - 0.14);
  return {
    ...steps(beat),
    arms: [
      [-0.42 + 0.36 * swing, -0.2 + 1.35 * swing],
      [0.42 + 0.36 * swing, 0.2 + 1.35 * swing],
    ],
  };
}

/** The elbows are bent, and the forearms go up and down against each other. */
function pumpArms(beat: number): Pose {
  const pump = sway(beat - 0.1);
  return {
    ...steps(beat),
    arms: [
      [-0.62 - 0.18 * pump, 0.95 - 1.1 * pump + PI * 0.45],
      [0.62 - 0.18 * pump, -0.95 - 1.1 * pump - PI * 0.45],
    ],
  };
}

/** One arm goes up to the side and the other one stays at the hip. The side changes slowly. */
function raiseArm(beat: number): Pose {
  const side = sway(beat / 2 + 0.25);
  const legs = steps(beat, 0.75);
  // The weight is on one foot, and the figure stays above the middle all the same.
  const shift = -3 * sway(beat);
  const [left, right] = [max(0, -side), max(0, side)];
  // At rest, the hand is at the hip. The arm goes up over the outside.
  return {
    ...legs,
    hips: legs.hips + shift,
    chestTilt: -0.16 * side,
    chest: legs.chest - 1.6 * side + shift,
    head: legs.head + shift,
    hem: legs.hem + shift,
    feet: [
      [legs.feet[0][0] + shift, legs.feet[0][1]],
      [legs.feet[1][0] + shift, legs.feet[1][1]],
    ],
    arms: [
      [-0.95 - 1.55 * left, 0.85 - 3.45 * left],
      [0.95 + 1.55 * right, -0.85 + 3.45 * right],
    ],
  };
}

/** Two turns on the spot, which open the coat. */
function turn(beat: number): Pose {
  const angle = beat * PI;
  const speed = sin((PI * beat) / 4);
  const front = cos(angle);
  return {
    hips: 0,
    hipTilt: 0,
    chest: 0,
    chestTilt: 0,
    head: 0,
    drop: 1.2 + bounce(beat),
    feet: [
      [-5 * front, 0.8 * bounce(beat)],
      [5 * front, 0.8 * bounce(beat + 0.5)],
    ],
    knees: [-0.8, 0.8],
    arms: [
      [-0.4 - 0.75 * speed, -0.2 - 1.1 * speed],
      [0.4 + 0.75 * speed, 0.2 + 1.1 * speed],
    ],
    hem: 1.5 * sin(angle),
    flare: 5.5 * speed,
    width: 0.62 + 0.38 * abs(front),
  };
}

/** The parts of the dance, each with its number of beats. */
const PARTS: readonly (readonly [(beat: number) => Pose, number])[] = [
  [swingArms, 8],
  [pumpArms, 4],
  [swingArms, 4],
  [raiseArm, 8],
  [swingArms, 4],
  [turn, 4],
];

/** The time in which one part goes over into the next one, in beats. */
const TRANSITION = 0.7;

/** Mixes two poses. */
function mix(from: Pose, to: Pose, share: number): Pose {
  const between = <T>(a: T, b: T): T => {
    if (typeof a === "number") return (a + ((b as number) - a) * share) as T;
    return (a as unknown[]).map((value, index) => between(value, (b as unknown[])[index])) as T;
  };
  const names = Object.keys(from) as (keyof Pose)[];
  return Object.fromEntries(names.map((name) => [name, between(from[name], to[name])])) as never;
}

function poseAt(beat: number): Pose {
  let start = 0;
  for (const [index, [part, beats]] of PARTS.entries()) {
    const local = (beat % BEATS) - start;
    if (local < beats) {
      const [next] = PARTS[(index + 1) % PARTS.length] ?? [part];
      const share = max(0, local - beats + TRANSITION) / TRANSITION;
      const smooth = share * share * (3 - 2 * share);
      return share > 0 ? mix(part(local), next(local - beats), smooth) : part(local);
    }
    start += beats;
  }
  return swingArms(0);
}

/** Calls a function for each dot of a rectangle that is on the grid. */
function eachDot(
  [left, top]: Point,
  [right, bottom]: Point,
  action: (x: number, y: number) => void,
) {
  for (let y = max(0, Math.ceil(top)); y <= min(ROWS - 1, bottom); y++) {
    for (let x = max(0, Math.ceil(left)); x <= min(COLUMNS - 1, right); x++) action(x, y);
  }
}

/** Sets the dots that are nearer to a line than a radius, from a share of its length on. */
function drawLine(
  dots: boolean[],
  isLit: boolean,
  [x1, y1]: Point,
  [x2, y2]: Point,
  radius: number,
  start = 0,
): void {
  const [dx, dy] = [x2 - x1, y2 - y1];
  const square = dx * dx + dy * dy || 1;
  const corner: Point = [min(x1, x2) - radius, min(y1, y2) - radius];
  eachDot(corner, [max(x1, x2) + radius, max(y1, y2) + radius], (x, y) => {
    const share = max(0, min(1, ((x - x1) * dx + (y - y1) * dy) / square));
    const [aside, below] = [x - x1 - share * dx, y - y1 - share * dy];
    if (share >= start && aside * aside + below * below < radius * radius) {
      dots[y * COLUMNS + x] = isLit;
    }
  });
}

/** Removes the parts of the figure that are too small to be recognised. */
function removeLooseDots(dots: boolean[]): void {
  const left = new Set(dots.flatMap((isLit, index) => (isLit ? [index] : [])));
  for (const first of left) {
    const part: number[] = [];
    const open = [first];
    for (let index = open.pop(); index !== undefined; index = open.pop()) {
      if (!left.delete(index)) continue;
      part.push(index);
      for (const row of [-COLUMNS, 0, COLUMNS]) {
        open.push(index + row - 1, index + row, index + row + 1);
      }
    }
    if (part.length < SMALLEST_PART) for (const index of part) dots[index] = false;
  }
}

/** The number of dots that a separate part of the figure has at least. */
export const SMALLEST_PART = 16;

/** The place at the end of a line from a point, at an angle. */
const along = ([x, y]: Point, angle: number, length: number): Point => [
  x + sin(angle) * length,
  y + cos(angle) * length,
];

/** A row of the coat: its height, its middle and half its width. */
type Row = readonly [number, number, number];

/** Returns the middle and half the width of the coat at a height, on a smooth outline. */
function coatAt(rows: readonly Row[], y: number): Point | undefined {
  const index = rows.findIndex(([height]) => height > y);
  const [upper, lower] = [rows[index - 1], rows[index]];
  if (upper === undefined || lower === undefined) return undefined;
  const share = (y - upper[0]) / (lower[0] - upper[0]);
  const smooth = share * share * (3 - 2 * share) * 0.6 + share * 0.4;
  return [upper[1] + (lower[1] - upper[1]) * smooth, upper[2] + (lower[2] - upper[2]) * smooth];
}

/** Returns whether each dot of the grid belongs to the figure, row by row. */
export function drawDancer(beat: number): boolean[] {
  const pose = poseAt(beat);
  const { width, drop } = pose;
  const middle = (COLUMNS - 1) / 2;
  const floor = ROWS - 3;
  const hipsAt: Point = [middle + pose.hips, 41 + drop];
  const chestAt: Point = [middle + pose.chest, 23 + drop];
  const headAt: Point = [middle + pose.head, 11.5 + drop];
  const hemY = 62.5 + drop * 0.5;

  const legs = ([-1, 1] as const).map((side, index) => {
    const [x, height] = pose.feet[index] ?? [0, 0];
    const foot: Point = [middle + x, floor - height];
    const hip: Point = [hipsAt[0] + side * 3.2 * width, hipsAt[1]];
    const knee: Point = [
      (hip[0] + foot[0]) / 2 + (pose.knees[index] ?? 0),
      (hip[1] + foot[1]) / 2 - height * 0.5,
    ];
    const toe: Point = [foot[0] + side * 2.4 * width, floor];
    return [hip, knee, foot, toe] as const;
  });
  const arms = ([-1, 1] as const).map((side, index) => {
    const [upper, fore] = pose.arms[index] ?? [0, 0];
    const reach = side * 7.4 * width;
    const shoulder: Point = [chestAt[0] + reach, chestAt[1] - 0.6 + reach * pose.chestTilt];
    const elbow = along(shoulder, upper, 11);
    const wrist = along(elbow, fore, 9);
    return [shoulder, elbow, wrist, along(wrist, fore, 2.2)] as const;
  });
  const coat: Row[] = [
    [chestAt[1] - 4.2, chestAt[0], 3 * width],
    [chestAt[1] - 0.6, chestAt[0], 8.4 * width],
    [chestAt[1] + 6, chestAt[0] + pose.hips * 0.1, 7.5 * width],
    [hipsAt[1] - 5, (hipsAt[0] * 2 + chestAt[0]) / 3, 5.7 * width],
    [hipsAt[1] + 2, hipsAt[0], 7 * width],
    [hemY, middle + pose.hem, (9.1 + pose.flare) * (width + 1) * 0.5],
  ];

  const dots: boolean[] = Array.from({ length: COLUMNS * ROWS }, () => false);
  for (const [hip, knee, foot, toe] of legs) {
    drawLine(dots, true, hip, knee, 2.7);
    drawLine(dots, true, knee, foot, 2.1);
    drawLine(dots, true, foot, toe, 1.7);
  }

  eachDot([0, chestAt[1] - 8], [COLUMNS, hemY + 6], (x, y) => {
    // The shoulders and the hips are tilted against each other, and the hem follows the hips.
    const share = max(0, min(1, (y - chestAt[1]) / (hipsAt[1] - chestAt[1])));
    const tilt = pose.chestTilt * (1 - share) + pose.hipTilt * share;
    const height = y - (x - chestAt[0] - (hipsAt[0] - chestAt[0]) * share) * tilt;
    const [axis, half] = coatAt(coat, height) ?? [0, 0];
    const offset = abs(x - axis);
    if (offset >= half) return;
    // The front edges meet at the belt. Above it is the collar, and below it the coat opens.
    const collar = (chestAt[1] + 5 - height) * 0.32;
    const opening = height > hipsAt[1] - 4 ? 0.55 + max(0, height - hipsAt[1] - 6) * 0.05 : 0;
    dots[y * COLUMNS + x] = offset > max(collar, opening) * width;
  });

  // A gap separates the arms from the coat behind them.
  for (const [shoulder, elbow, wrist, hand] of arms) {
    drawLine(dots, false, shoulder, elbow, 3.7, 0.45);
    drawLine(dots, false, elbow, wrist, 3.4);
    drawLine(dots, false, wrist, hand, 2.9);
  }

  drawLine(dots, true, headAt, [chestAt[0], chestAt[1] - 2.6], 1.9);
  eachDot([headAt[0] - 6, headAt[1] - 9], [headAt[0] + 6, headAt[1] + 5], (column, row) => {
    const [x, y] = [column - headAt[0], row - headAt[1]];
    const jaw = (y > 0 ? 3.7 - (y / 5.4) ** 2 * 1.5 : 3.7) * (0.8 + 0.2 * width);
    // The hair is high at the front and swept to one side.
    const isHair =
      (x / 5) ** 2 + ((y + 3.6) / 3) ** 2 < 1 || ((x - 1.4) / 4.4) ** 2 + ((y + 5.8) / 3) ** 2 < 1;
    if (isHair || (abs(x) < jaw && y > -4)) dots[row * COLUMNS + column] = true;
  });

  for (const [shoulder, elbow, wrist, hand] of arms) {
    drawLine(dots, true, shoulder, elbow, 2.5);
    drawLine(dots, true, elbow, wrist, 2.2);
    drawLine(dots, true, wrist, hand, 1.7);
  }
  removeLooseDots(dots);
  return dots;
}
