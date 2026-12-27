# Anti-Slop checks

*Adapted for Momo from [Impeccable](https://github.com/pbakaus/impeccable). Copyright 2025 Paul Bakaus. Apache-2.0.*

Use these cues to investigate a generic result. Compare the screen with the brief and a nearby screen serving the same purpose. Keep deliberate conventions. A familiar pattern alone earns no finding.

| Cue | Test the cost | Owner |
| --- | --- | --- |
| Purple-to-blue gradient on headlines, buttons and status | Does the same accent make a passive label look actionable or obscure a state? Compare with the project's semantic colors. | `better-colors` |
| Cards nested inside cards | Does each boundary group distinct content or a separate interaction? Trace which items the action affects with the inner frame removed. | `better-layout` |
| Oversized gaps or padding | At a supported width, does spacing separate a label from its value or push the next step out of view without a cue? | `better-layout` |
| Decorative icons and badges on every row | Which marks identify a real action or status? Check whether decoration competes with a warning or looks clickable. | `better-ui` |
| The same hero and three equal tiles for every task | Swap in another product's headings. If the structure still fits, check what this task lost, such as aligned prices for comparison or the actual work in a gallery. | `better-layout` |

Check the rendered state before making a visual claim. For example, keep a brand gradient when the selected tab remains distinct. If it obscures the selection, cite `path:line`, the state and the effect on the task. Mark checks you cannot run **Not verified**. Report each root cause once under the existing severity rules.
