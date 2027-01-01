//! The decision records that the site publishes, and the paths that it never links to.
//!
//! The lists are explicit, so that a new file in `docs/` stays unpublished until somebody has read
//! it for this purpose.

/** The documents for contributors, which the site does not publish. */
export const UNPUBLISHED_DOCUMENTS: readonly string[] = ["MISSION.md", "code-standard.md"];

/**
 * The numbers of the decision records that the site does not publish. They describe the private
 * hosts and the working environment of the maintainer, and not Kiln.
 */
export const UNPUBLISHED_DECISIONS: readonly number[] = [1, 57, 65, 73, 78, 159, 161, 182, 183];

/** The numbers of the published decision records. */
export const PUBLISHED_DECISIONS: readonly number[] = [
  2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27,
  28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 46, 47, 48, 49, 50, 51,
  52, 53, 54, 55, 56, 58, 59, 60, 61, 62, 63, 64, 66, 67, 68, 69, 70, 71, 72, 74, 75, 76, 77, 79,
  80, 81, 82, 83, 84, 85, 86, 87, 88, 89, 90, 91, 92, 93, 94, 95, 96, 97, 98, 99, 100, 101, 102,
  103, 104, 105, 106, 107, 108, 109, 110, 111, 112, 113, 114, 115, 116, 117, 118, 119, 120, 121,
  122, 123, 124, 125, 126, 127, 128, 129, 130, 131, 132, 133, 134, 135, 136, 137, 138, 139, 140,
  141, 142, 143, 144, 145, 146, 147, 148, 149, 150, 151, 152, 153, 154, 155, 156, 157, 158, 160,
  162, 163, 164, 165, 166, 167, 168, 169, 170, 171, 172, 173, 174, 175, 176, 177, 178, 179, 180,
  181, 184, 185, 186, 187, 188, 189, 190, 191, 192, 193, 194, 195, 196, 197, 198, 199, 200, 201,
  202, 203, 204, 205, 206, 207, 208, 209, 210, 211, 212, 213, 214, 215, 216, 217, 218, 219, 220,
  221, 222, 223, 224, 225, 226, 227, 228, 229, 230, 231, 232, 233, 234, 235, 236, 237, 238, 239,
  240, 241, 244, 245, 246, 247, 248, 249, 250, 251, 252, 253, 254, 255, 257, 258, 259, 260, 261,
  262, 263, 264, 265, 266, 267, 268, 269, 270, 271, 272, 273, 274, 275, 276, 277, 279, 280, 281,
  282, 283, 285, 287, 289, 290, 291, 293, 299, 300, 301, 302, 305, 311, 315, 316, 318,
];

/** Paths that a published page may mention, but that the site must not lead to. */
const WITHHELD_PATHS: readonly RegExp[] = [
  /^docs\/MISSION\.md$/,
  /^docs\/lab(\/|$)/,
  /^docs\/research(\/|$)/,
  /^docs\/benchmarks\/pentium-j5040-/,
  /^STATUS\.md$/,
];

/** Returns whether a link to this path of the repository has to become plain text. */
export function isWithheld(path: string): boolean {
  if (WITHHELD_PATHS.some((pattern) => pattern.test(path))) return true;
  const decision = /^docs\/decisions\/(\d{4})-/.exec(path)?.[1];
  return decision !== undefined && !PUBLISHED_DECISIONS.includes(Number(decision));
}
