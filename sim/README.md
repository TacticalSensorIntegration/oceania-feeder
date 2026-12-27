# Simulators

Made-up receivers and a stand-in server, for the tests and for trying a feeder without hardware. Nothing here is installed on a feeder. All positions are around the Sydney Opera House.

| File | Is | Used by |
|---|---|---|
| `beast_sim.py` | aircraft messages in Beast format | `receiver_sim.py`, or by hand into a readsb |
| `receiver_sim.py` | a receiver with Beast output on a port | `linux/tests`, `docker/test.sh` |
| `server_sim.py` | feed.oceania.watch: linking, the feeds, MLAT | `linux/tests`, `docker/test.sh` |
| `aero_sim.py` | an Aerobits aircraft receiver on a serial port | `linux/tests` |
| `serial_sim.py` | an Aerobits and a dAISy on serial ports, for Wine | `windows/tests` |
| `rid_sim.py` | DJI drones, posted to the real server as simulated, or sent as an ANTSDR would | by hand, on a linked feeder |
