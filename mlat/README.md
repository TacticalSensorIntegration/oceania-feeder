# oceania-mlat

An MLAT client in Rust, one small program without Python. It reads a receiver's Beast output (readsb, dump1090) and sends an [mlat-server](https://github.com/wiedehopf/mlat-server) the raw Mode S messages it asks for, with the receiver's timestamps. The server works out where an aircraft is from when several receivers heard the same message.

```sh
cargo build --release
oceania-mlat --input 127.0.0.1:30005 --server HOST:PORT --user NAME --uuid UUID --lat -33.857 --lon 151.215 --alt 60
```

`--alt` is in metres above the ellipsoid. `--stats FILE` keeps how the server sees the receiver. It doesn't receive results, and has no UDP and no input but Beast.

[GPL-3.0 or later](LICENSE). It is a rewrite of the parts of [mlat-client](https://github.com/wiedehopf/mlat-client) 0.4.2 that a feeder needs, copyright 2015 Oliver Jowett and others.
