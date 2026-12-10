# Agents

Prism has no comments and no documentation apart from README.md, the licence
and notice files, and this file. The code is the documentation: an agent that
reads it should be able to understand the whole project.

## Knowledge lives in the code

Put what you know into the code itself:

- precise names for modules, types, functions and variables
- named constants instead of bare literals
- an extracted function for any step that would need explaining
- newtypes and enums for units, states and invariants
- asserts with messages for assumptions, including the ones a SAFETY note would hold
- tests named after the behaviour they pin

`prism-lint` runs from every crate's build script and fails the build on any
comment, doc comments included. If you feel a comment is needed, the code is
not clear yet: restructure it until the comment adds nothing.

## Missed patterns are bad patterns

When you find you didn't follow a pattern the codebase already uses, the
pattern is at fault, not you: its structure didn't make it the obvious way.
Tell the user which pattern you missed and why it wasn't obvious. Then
propose how to make it a good one, by changing its types, module boundaries
or names so that following it is the natural thing to do.

## Tests

While iterating, run only the tests your change touches: one crate,
`--test <file>`, or a name filter. After a fix, re-run only the target that
failed. Run the full workspace once, at the end. Pipe test output through
`tee` to a log file so progress is visible while it runs.
