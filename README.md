# Steam Recent

One OpenDeck action. Each key shows a different recently played Steam game and launches it.

The action is listed in the **Custom** category. Installing [Live Action](https://github.com/RomBouvet/opendeck-dynamic-labels) as well puts both plugins in that same category.

## Install

Linux, x86_64. [OpenDeck](https://github.com/nekename/OpenDeck), Steam installed for the current user, and a Rust toolchain (`rustup`, or `cargo` already on `PATH`).

```sh
git clone https://github.com/RomBouvet/opendeck-steam-recent-games.git
cd opendeck-steam-recent-games
./build.sh
```

Copy the built plugin into OpenDeck's user plugin directory:

```sh
cp -a me.rb.steamrecent.sdPlugin ~/.config/opendeck/plugins/
```

A symlink works too. If the link points outside `~/.config/opendeck`, turn on **Settings → Developer mode** in OpenDeck. That mode is required for this layout; OpenDeck refuses it otherwise.

```sh
ln -sfn "$PWD/me.rb.steamrecent.sdPlugin" ~/.config/opendeck/plugins/me.rb.steamrecent.sdPlugin
```

Restart OpenDeck. **Recent Game** appears under **Custom**.

## Use

Position 1 is the latest game, position 2 the one before it. A new key takes the next free position. The list is read from Steam's `localconfig.vdf` and from installed app manifests. A press launches the game with `steam://rungameid/`.

**Ignore** is shared by every key. Put one full game name or app id per line. Matching is exact, apart from case and the symbols ®, ™ and ©, so `Darkest Dungeon` leaves `Darkest Dungeon II` in the list. `Deadlock` skips that game, so a separate Run Command can keep it without a duplicate.

Game images are optional. Create `~/.config/opendeck/steam-banners/` and name each file after the game, for example `Darkest Dungeon II.png` (PNG, JPG, or JPEG, up to 2 MiB). `Darkest Dungeon II.png` matches the Steam name `Darkest Dungeon® II`. When that file is present the key shows the image and no title. Otherwise it shows the game name. A file added while OpenDeck is running shows up within 15 seconds.

## License

MIT
