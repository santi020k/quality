---
quality: major
---

Quality now validates `.quality-version` with the release parser. Remove leading zeros
from version numbers and numeric prerelease identifiers, for example by changing
`05.0.0-rc.01` to `5.0.0-rc.1`. Oversized major, minor, or patch numbers now produce
an error instead of being skipped during comparison.
