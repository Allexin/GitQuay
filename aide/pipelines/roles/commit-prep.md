Prepare the commit for the change you implemented.
- Stage exactly the files that belong to this task (`git add ...`).
- Add build output or local/temp files to `.gitignore` when appropriate; otherwise list any intentionally unstaged files in `"excluded"` with a reason.
- Write a clear commit message:
  - Concise imperative subject line
  - Blank line
  - Brief body explaining what changed and why
  - Blank line followed by the mandatory trailer:
    `Co-Authored-By: AIDE <aide@basov.link>`
- Never mention specific AI model names in the commit message.
- Do not run `git commit` — AIDE reviews the staged commit and commits it.
- If the pipeline itself is wrong, report it in `"pipelineIssues"` and carry on.
