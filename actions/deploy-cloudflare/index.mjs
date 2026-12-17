import { runAction } from "./deploy.mjs";

try {
  await runAction();
} catch (error) {
  const message = error instanceof Error ? error.message : "Deployment failed.";
  const escaped = message.replaceAll("%", "%25").replaceAll("\r", "%0D").replaceAll("\n", "%0A");
  process.stdout.write(`::error::${escaped}\n`);
  process.exitCode = 1;
}
