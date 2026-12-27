//! The parts of OpenAPI 3.1 and JSON Schema that `docs/openapi.json` uses.

/** A JSON Schema. */
export interface Schema {
  $ref?: string;
  type?: string | string[];
  description?: string;
  properties?: Record<string, Schema>;
  required?: string[];
  items?: Schema;
  additionalProperties?: boolean | Schema;
  anyOf?: Schema[];
  oneOf?: Schema[];
  const?: string;
  default?: unknown;
  format?: string;
  pattern?: string;
  minimum?: number;
  maximum?: number;
  minItems?: number;
  contentSchema?: Schema;
}

/** The content of a request or a response, by media type. */
export type BodyContent = Record<string, { schema?: Schema }>;

/** One request of the API. */
export interface Operation {
  operationId: string;
  summary: string;
  description?: string;
  parameters?: {
    name: string;
    in: string;
    description?: string;
    required?: boolean;
    schema: Schema;
  }[];
  requestBody?: { content: BodyContent };
  responses: Record<string, { description: string; content?: BodyContent }>;
}

/** The document. */
export interface OpenApi {
  paths: Record<string, Record<string, Operation>>;
  components: { schemas: Record<string, Schema> };
}

/** Returns the name of a schema that is defined elsewhere in the document. */
export function referencedName(schema: Schema): string | undefined {
  return schema.$ref?.replace("#/components/schemas/", "");
}

/** Returns a schema without the alternative `null`, which only means that a field can be left out. */
export function withoutNull(schema: Schema): Schema {
  const alternatives = schema.anyOf?.filter(({ type }) => type !== "null");
  if (alternatives?.length === 1 && alternatives[0] !== undefined) return alternatives[0];
  if (Array.isArray(schema.type)) {
    const types = schema.type.filter((type) => type !== "null");
    return { ...schema, type: types.length === 1 ? (types[0] ?? "") : types };
  }
  return schema;
}
