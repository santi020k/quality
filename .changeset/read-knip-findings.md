---
"quality": patch
---

The Knip adapter reads Knip's annotation report, so each finding has its file, line, severity, and issue type, such as `knip/unused-dependencies`, and `quality baseline create` accepts it. Before, Quality parsed Knip's default table, put the package name into the path and the column into the message, and refused to baseline Knip.
