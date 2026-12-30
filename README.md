# ![Master Memory Unit](docs/banner.svg)

**Master Memory Unit gives AI agents persistent memory across sessions, stored on your own machine.**

## Build

To build the programs, run `cargo build --release`. The [tool guide](docs/mcp-guide.md) explains how to connect a client.

## Create the memory folder

The programs keep the memory in `/master/memory`. Create this folder once, and make your user its owner:

```sh
sudo install -d -m 700 -o "$(id -un)" -g "$(id -gn)" /master/memory
```

Only your user can read and write there. Start the programs as this user, without `sudo`.

To use another folder, set `MMU_ROOT` to its full path.

## License

[Apache 2.0](license.txt). Made by Core Control Unit, [www.ccunit.net](https://www.ccunit.net).
