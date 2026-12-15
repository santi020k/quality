import * as core from "@actions/core";
import { runReview } from "./run.js";

runReview(process.env).catch(() => {
  core.setOutput("status", "error");
  core.warning("Unable to write the Quality AI review summary.");
});
