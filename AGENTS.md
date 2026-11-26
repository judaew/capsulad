# Agents

## Documentation Style

- Prefer simple wording over unnecessarily complex or verbose explanations.
- Avoid redundant explanations and duplication across documentation files.
- Prefer ASCII operators and character sequences over their Unicode equivalents.
- Use `->` instead of `→`, `>=` instead of `≥`, `<=` instead of `≤`,
  `!=` instead of `≠`, and `...` instead of `…` etc.
- Use `-` instead of typographic dashes (`–`, `—`).
- Apply these conventions consistently across Markdown files,
  docstrings, code comments, and other documentation.

## Commit attribution

- Commits made with AI assistance must include an `Assisted-by:` trailer as the
  last paragraph of the commit message:

      Assisted-by: <agent>

  Example: `Assisted-by: OpenCode`.
- `Co-authored-by:` is reserved for humans. Never put an AI tool, a model, or a
  noreply address there. `Signed-off-by:` is also human-only and must not be
  added on behalf of the user.
- The person who commits remains the author and is responsible for reviewing
  all AI-produced changes. AI agents must not commit on their own.
- If AI was not involved, add no trailer.
