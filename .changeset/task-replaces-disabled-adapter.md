---
"quality": minor
---

A task may use a built-in adapter's ID, such as `knip`, when `tools.knip.enabled: false` turns the adapter off; the task then replaces it. Otherwise the error now says to rename the task or disable the adapter, instead of only "conflicts with another configured adapter".
