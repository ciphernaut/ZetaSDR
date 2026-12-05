# Make your own theme

Verified: test captures only

This page shows how to make your own theme from a built-in one. The folder format and every hook
are in [Themes](../reference/themes.md).

## Before you start

`zeta themes list` shows the six built-ins (`console`, `plain`, `cyberpunk`, `terminal`,
`psytrance`, `vibecoder`) as `ready`.

```bash
mkdir -p ~/.config/zetasdr/themes
cp -r themes/plain ~/.config/zetasdr/themes/mine
```

Edit `mine/theme.json` (`id` `mine`, the same as the folder; a few `tokens`) and put any extra rules
in `mine/style.css`. Restart the node, then type `view set theme mine` in the command bar.

## Check the result

`zeta themes list` shows `mine` as `ready`; a typo shows it `broken` with the field, and
the node logs `zeta: theme mine (<path>): <field>: <error>` at startup.

## Stop

`view set theme console` returns the default; delete the folder to remove the theme.

## Troubleshooting

A stored theme that is no longer ready falls back to `console`. Style the hooks listed in
[Themes](../reference/themes.md), not other markup.
