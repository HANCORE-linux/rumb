<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/logo-dark.png">
    <img src="docs/logo-light.png" alt="rumb" width="320">
  </picture>
</h1>

<p align="center">Track software health. Spot trouble early.</p>

<p align="center">A terminal dashboard for Arch Linux, Omarchy, Ubuntu and Debian: what the next update brings, what is already failing, and the live load of CPU, RAM, GPU and network. It only reads and never asks for root.</p>

<p align="center">
  <img src="docs/scan.gif" alt="The eye glances from tile to tile while the scan runs" width="100%">
</p>

## Omarchy

```sh
omarchy pkg add rumb     # install
omarchy update           # update, with the rest of the system
omarchy pkg drop rumb    # uninstall
```

## Arch Linux, from source

```sh
sudo pacman -S --needed git make cargo jq pacman-contrib fakeroot
git clone https://github.com/HANCORE-linux/rumb && cd rumb
make && sudo make install                  # install
git pull && make && sudo make install      # update
sudo make uninstall                        # uninstall
```

`make install` puts rumb in `/usr/local`, and `/usr/local/bin` comes before `/usr/bin` in `PATH`. Before you switch to the Omarchy package, run `sudo make uninstall` in the `rumb` folder (clone it again if it is gone), or `rumb` keeps starting the old copy.

## Ubuntu 26.04 and Debian 13

Download `rumb_…_amd64.deb` from the [latest release](https://github.com/HANCORE-linux/rumb/releases/latest), then:

```sh
sudo apt install ./rumb_*_amd64.deb        # install, or update with a newer file
sudo usermod -aG systemd-journal $USER     # only on Debian: lets rumb read the system journal, after the next login
sudo apt remove rumb                       # uninstall
```

## Ubuntu 26.04, from source

```sh
sudo apt install git make cargo jq
git clone https://github.com/HANCORE-linux/rumb && cd rumb
make && sudo make install                  # install
git pull && make && sudo make install      # update
sudo make uninstall                        # uninstall
```

## Debian 13, from source

Debian 13 ships an older Rust than rumb needs, so `rustup` brings a current one.

```sh
sudo apt install git make gcc jq rustup
rustup default stable
git clone https://github.com/HANCORE-linux/rumb && cd rumb
make && sudo make install                  # install
sudo usermod -aG systemd-journal $USER     # lets rumb read the system journal, after the next login
git pull && make && sudo make install      # update
sudo make uninstall                        # uninstall
```

Run `rumb`. The manual is `man rumb`.

## Terminals

rumb draws its page as images.

- foot, kitty and Ghostty are supported.
- A terminal that cannot show images, such as Alacritty, gets the page in characters: the tiles, the hardware load, the lists and the windows, without the eye. The terminals that come with Ubuntu and Debian show the page in characters; `sudo apt install foot` brings one that shows the eye.
- Inside tmux, rumb shows the page in characters too.
- Other terminals are untested.

The window needs at least 80×24 characters. The eye appears from about 150×44, depending on the font; a smaller window shows the values as lines and one list at a time.

## Themes

rumb takes its colours from the current Omarchy theme and follows it when it changes. Without Omarchy it uses Labra.

- Press `Esc` with nothing open to show the options in the pupil. `←` and `→` change the theme at once, typing keeps the themes whose names contain the text, and rumb remembers the choice for the next start.
- `rumb --theme <name>` or `RUMB_THEME=<name> rumb` starts with another theme. `rumb --themes` lists the names.
- On Omarchy, `system` goes back to the current Omarchy theme.

## CPU load

The eye runs at 60 frames per second and at 30 on battery. Fewer frames need less CPU: press `Esc`, then `Tab`, and choose 30 or 15 with `←` and `→`. rumb remembers the choice. While Hyprland shows another workspace, the eye stops.

## Contributing

- [CONTRIBUTING.md](CONTRIBUTING.md) explains how to build rumb, run the checks and open a pull request.
- Design changes are not accepted, only proposals: open an issue with before/after screenshots.

[MIT](LICENSE)
