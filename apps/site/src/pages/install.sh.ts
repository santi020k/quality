// Serves the installer at the root of the repository, so `curl -fsSL https://quality.santi020k.com/install.sh | sh`
// runs the same script as the release that it installs. public/_headers serves it as plain text.
import script from "../../../../install.sh?raw";

export const prerender = true;

export function GET() {
  return new Response(script, { headers: { "Content-Type": "text/plain; charset=utf-8" } });
}
