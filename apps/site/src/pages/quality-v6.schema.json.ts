// Keep the versioned URL available to editors in development and production.
import schema from "../../public/quality.schema.json";

export const prerender = true;

export function GET() {
  return Response.json({ ...schema, $id: new URL("quality-v6.schema.json", schema.$id).href });
}
