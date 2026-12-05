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

2. Edit `mine/theme.json`: set `id` to `mine`, the same as the folder, and change a few `tokens`.
3. Put any extra rules in `mine/style.css`.
4. Restart the node.
5. Type `view set theme mine` in the page's command bar.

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
