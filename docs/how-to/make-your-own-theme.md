# Make your own theme

Verified: test captures only

This page makes your own theme for the web page from a built-in one.

[Themes](../reference/themes.md) gives the folder format and every hook.

## Before you start

`zeta themes list` shows the six built-in themes as `ready`: `console`, `plain`, `cyberpunk`,
`terminal`, `psytrance` and `vibecoder`.

## Steps

1. Copy a built-in theme into your themes folder, as `mine`.

   ```bash
   mkdir -p ~/.config/zetasdr/themes
   cp -r themes/plain ~/.config/zetasdr/themes/mine
   ```

   With only the binary and no checkout, fetch the starting files from a running node instead:
   `/ui/themes/plain/theme.json` and `/ui/themes/plain/style.css` (no bearer needed). The
   `style.css` comes back wrapped in the theme's scope, so start from `theme.json` and an empty
   `style.css`.

2. In `~/.config/zetasdr/themes/mine/theme.json`, set `"id": "mine"` and `"name": "Mine"`.

   The `id` must be the same as the folder name.

3. Change a few `tokens` in `mine/theme.json`, such as these three.

   ```json
   "--accent": "#ffb454",
   "--text": "#e8e2d4",
   "--radius-bar": "8px"
   ```

4. Put any extra rules in `mine/style.css` (the file is empty in `plain`).

   ```css
   .job-tag.speaking { outline: 2px solid var(--accent); }
   ```

5. Restart the node with `--themes-dir ~/.config/zetasdr/themes`, or leave it at its default.
6. Type `view set theme mine` in the page's command bar.

## Check the result

`zeta themes list` shows `mine` as `ready`. A typo shows it as `broken`, with the field. The node
then logs `zeta: theme mine (<path>): <field>: <error>` at startup.

## Stop

`view set theme console` returns to the default. Delete the folder to remove the theme.

## Troubleshooting

| Symptom | Cause | Fix |
|---|---|---|
| The page shows `console` instead of your theme | A stored theme that is no longer ready falls back to `console` | Fix the field that `zeta themes list` names. |

Style the hooks listed in [Themes](../reference/themes.md), not other markup.

## Related

- [Themes](../reference/themes.md): the folder format, the tokens and the hooks.
- [The web page](../reference/web-page.md): the command bar and its view settings.
