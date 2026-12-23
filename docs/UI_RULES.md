# 画面の規則（利用者の原文）

𝗧𝗲𝘅𝘁
- Delete all text the user can act without. Don't over-explain, especially with sublabels
- Use words customers understand, with one term per concept on every surface. Don't leak codebase details or tech jargon into the UI.
- Put helpful but secondary explanations in tooltips, not directly on the page as sublabels or walls of text
- Show each fact once per page
-  HTML inputs only need 1 label. Don't add a sublabel except when displaying an error code
- Write plain, literal copy. No slogans, cute headings, or "X, not Y" phrasing.
- Buttons name the exact action ("Create X", not "Submit").
- No eyebrow labels, zero-padded numbering ("01", "02"), or all caps.
- Never join words with separator characters (`word · word`, `a | b`). Use a layout that fits the content.

𝗟𝗲𝘀𝘀 𝗨𝗜

- Be as minimal as reasonably possible. A page shouldn't feel busy or overwhelm the user with text or busy UI
- Delete low-value data: unnecessary counts or timestamps, KPI tiles, and share bars, unless the user can act on them.
- Use the fewest borders possible, and never nest them.
- Never use a colored left border as an accent.
- Use a badge only for an exception the user must notice, never for the default case or plain metadata.
- Use color only for meaning.
- No glows, gradients, pulsing dots, or decorative icons.
- Never use `IconSparkles`. Pick an icon that matches the meaning.
- Hide a section that doesn't apply. Show an empty state with a CTA only when the user can add the missing data.

𝗟𝗮𝘆𝗼𝘂𝘁
- Use the proximity principle in all designs: related items sit close together, and larger gaps between groups give the page visual breaks.
- Put each control next to the thing it changes.
- Keep the main content above the fold on a 14-inch laptop, and check narrow widths.
- Give each view one dominant element.
- Use the shared page container. Inside it, use the available width before wrapping or truncating, and don't add extra max widths to text.
- Align items exactly, and give sibling controls the same size.
- No layout shift: reserve space for loading, hover, and selected states, and never change font weight on selection.

𝗕𝗲𝗵𝗮𝘃𝗶𝗼𝗿
- Make the full row clickable, with a cue that is visible before hover.
- Show a summary first, and cap long lists with "Show more".
- Use one skeleton that matches the final layout. Never chain skeletons or flash an empty state while loading.
- Use one filled primary button per view.
- Never nest modals. Find or propose a different mechanism.
- Keep tabs and filters in the URL so views are shareable and survive a refresh.

𝗖𝗼𝗻𝘀𝗶𝘀𝘁𝗲𝗻𝗰𝘆
- Reuse the existing component, and apply each change to all sibling pages.
- Keep pages simple but not bland, with one strong visual anchor.
- Show logos instead of words whenever possible for brands, dependencies, and integrations.
- Use monospace only for literal machine text (code, commands, IDs) and the existing button and badge themes. Dropdown and menu options use the body font.
- Draw charts with straight lines and square marks. Always show isolated points.

𝗣𝗮𝗽𝗲𝗿/𝗙𝗶𝗴𝗺𝗮/𝗦𝘂𝗯𝗳𝗿𝗮𝗺𝗲 𝗮𝗻𝗱 𝗽𝗿𝗼𝗰𝗲𝘀𝘀
- For a large redesign, draw about 3 structurally different options in the design tool, then wait for a choice before coding.
- Study Mobbin or an alternative to find inspiration and best practices.
- Critique your own screen, then delete more, before showing it.
- When removing UI, clean up any obsolete plumbing and zombie code wherever necessary.
