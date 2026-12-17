// Serves the PowerShell installer at the root of the repository, for
// `irm https://quality.santi020k.com/install.ps1 | iex`. public/_headers serves it as plain text, which
// PowerShell needs to run it.
import script from "../../../../install.ps1?raw";

export const prerender = true;

export function GET() {
  return new Response(script, { headers: { "Content-Type": "text/plain; charset=utf-8" } });
}
