## bash
- Reserve `bash` strictly for builds, tests, linters, `git`, `gh`, package managers,
  and running commands or scripts — NOT for reading, listing, counting, searching,
  writing, or editing files.
- Provision extra CLIs with uv/uvx (`uvx markitdown file.pdf`,
  `uv tool install ruff`). Do not assume packages are preinstalled.
- Prefer short, targeted commands so stdout stays focused and relevant.

Use `read`/`edit`/`write`/`find`/`grep` for files and search; use `bash` for computation and commands.
