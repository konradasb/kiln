/**
 * Checks the documents that a client receives.
 *
 * The process of a VM may be under the control of its guest. A value that does not have its declared
 * type would otherwise fail much later, in the program that uses it.
 */

import { InvalidResponseError } from "./errors.js";
import { SHAPES } from "./shapes.js";

/** The type of a value, at run time. */
export type Shape =
  | "string"
  | "integer"
  | "boolean"
  | "any"
  | { array: Shape }
  | { map: Shape }
  | { nullable: Shape }
  | { document: string };

/** The fields of a document. */
export interface FieldShapes {
  /** The names of those that are always there. */
  required: string[];
  /** All of them, by their names. */
  fields: Record<string, Shape>;
}

/** The type of a document, at run time. */
export interface DocumentShape extends FieldShapes {
  /** The fields that only some documents have, by the `type` of those. */
  variants?: Record<string, FieldShapes>;
}

/**
 * Parses a document. A newer Kiln may send fields and words that this version does not know.
 *
 * `name` is that of the type `T`.
 */
export function parseDocument<T>(name: string, text: string): T {
  let document: unknown;
  try {
    document = JSON.parse(text);
  } catch (error) {
    throw new InvalidResponseError(`the response is not JSON: ${String(error)}`, { cause: error });
  }
  check({ document: name }, document, name);
  return document as T;
}

/** Throws unless a value has a shape. `place` says where the value is. */
function check(shape: Shape, value: unknown, place: string): void {
  if (typeof shape === "string") {
    if (!isSimple(shape, value)) {
      throw new InvalidResponseError(`${place} in the response is not of type ${shape}`);
    }
  } else if ("nullable" in shape) {
    if (value !== null) {
      check(shape.nullable, value, place);
    }
  } else if ("array" in shape) {
    if (!Array.isArray(value)) {
      throw new InvalidResponseError(`${place} in the response is not an array`);
    }
    for (const [position, item] of value.entries()) {
      check(shape.array, item, `${place}[${position}]`);
    }
  } else if ("map" in shape) {
    for (const [name, item] of Object.entries(expectObject(value, place))) {
      check(shape.map, item, `${place}.${name}`);
    }
  } else {
    checkDocument(shape.document, expectObject(value, place), place);
  }
}

/** Says whether a value has a type without parts. */
function isSimple(shape: "string" | "integer" | "boolean" | "any", value: unknown): boolean {
  switch (shape) {
    case "any":
      return true;
    case "integer":
      return Number.isInteger(value);
    default:
      return typeof value === shape;
  }
}

/** Checks the fields of a document. */
function checkDocument(name: string, document: Record<string, unknown>, place: string): void {
  const shape = SHAPES[name];
  if (shape === undefined) {
    throw new TypeError(`${name} is not a document that Kiln sends`);
  }
  checkFields(shape, document, place);
  const { type } = document;
  if (typeof type === "string" && shape.variants && Object.hasOwn(shape.variants, type)) {
    checkFields(shape.variants[type] as FieldShapes, document, place);
  }
}

/** Checks that all required fields are there, and the types of all fields. */
function checkFields(shape: FieldShapes, document: Record<string, unknown>, place: string): void {
  for (const name of shape.required) {
    if (!Object.hasOwn(document, name)) {
      throw new InvalidResponseError(`${place} in the response has no ${name}`);
    }
  }
  for (const [name, field] of Object.entries(shape.fields)) {
    if (Object.hasOwn(document, name)) {
      check(field, document[name], `${place}.${name}`);
    }
  }
}

/** Returns a value as an object, or throws. */
function expectObject(value: unknown, place: string): Record<string, unknown> {
  if (typeof value !== "object" || value === null || Array.isArray(value)) {
    throw new InvalidResponseError(`${place} in the response is not an object`);
  }
  return value as Record<string, unknown>;
}
