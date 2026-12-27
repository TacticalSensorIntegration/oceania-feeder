VERSION     := $(shell cat linux/VERSION)
DIST        := $(CURDIR)/dist
FEEDER_IMG  ?= oceania-feeder-build
FEEDER_RUN   = docker run --rm -u $$(id -u):$$(id -g) -e HOME=/tmp -v "$(CURDIR):/src" -v "$(DIST)/feeder:/out"
WINIMG      ?= oceania-feeder-winbuild
FEED_SERVER ?= feed.oceania.watch
# Optional signing: SIGN_PFX=/path/to/certificate.pfx, its password in the environment as SIGN_PFX_PASSWORD.
SIGN_RUN    := $(if $(SIGN_PFX),-v "$(abspath $(SIGN_PFX)):/sign/cert.pfx:ro" -e SIGN_PFX=/sign/cert.pfx -e SIGN_PFX_PASSWORD -e SIGN_TS_URL,)
WIN_RUN      = docker run --rm -u $$(id -u):$$(id -g) -e HOME=/tmp -e FEED_HOST= -e FEED_PORT=30004 -e FEED_SERVER=$(FEED_SERVER) $(SIGN_RUN) -v "$(CURDIR):/src" -v "$(DIST)/windows:/out" $(WINIMG)

.PHONY: map bundle windows windows-image windows-test feeder-windows test docker-test check feeder feeder-image feeder-test readsb

bundle: feeder readsb map
	linux/bundle.sh --feeder $(DIST)/feeder --readsb $(DIST)/linux/readsb --map $(DIST)/linux/map-stage --out $(DIST) \
	  --version $(VERSION) --feeder-licenses $(DIST)/feeder/THIRD-PARTY-oceania-feeder.txt

windows: windows-image feeder-windows
	mkdir -p $(DIST)/windows
	$(WIN_RUN) /src/windows/build.sh all

windows-image:
	docker build -t $(WINIMG) windows

windows-test: windows-image
	$(WIN_RUN) /src/windows/build.sh test

feeder-windows: feeder-image
	mkdir -p $(DIST)/feeder
	$(FEEDER_RUN) $(FEEDER_IMG) /src/feeder/build/build.sh windows
	$(FEEDER_RUN) $(FEEDER_IMG)-verify /src/feeder/build/verify.sh windows
	$(FEEDER_RUN) -e CARGO_HOME=/src/feeder/target/docker-cargo $(FEEDER_IMG) \
	  sh -c 'python3 /src/feeder/build/third-party.py /src/feeder x86_64-pc-windows-gnu > /out/THIRD-PARTY-oceania-feeder-windows.txt'

feeder-image:
	docker build --target build -t $(FEEDER_IMG) feeder/build
	docker build --target verify -t $(FEEDER_IMG)-verify feeder/build

feeder: feeder-image
	mkdir -p $(DIST)/feeder
	$(FEEDER_RUN) $(FEEDER_IMG) /src/feeder/build/build.sh linux
	$(FEEDER_RUN) $(FEEDER_IMG)-verify /src/feeder/build/verify.sh linux
	$(FEEDER_RUN) -e CARGO_HOME=/src/feeder/target/docker-cargo $(FEEDER_IMG) \
	  sh -c 'python3 /src/feeder/build/third-party.py /src/feeder > /out/THIRD-PARTY-oceania-feeder.txt'

# The local map for the Linux bundle (tar1090, the aircraft list, the Network page), staged by the
# Windows build image, which has the pinned tar1090.
map: windows-image
	mkdir -p $(DIST)/linux/map-stage
	docker run --rm -u $$(id -u):$$(id -g) -e HOME=/tmp -v "$(CURDIR):/src" -v "$(DIST)/linux/map-stage:/out" $(WINIMG) /src/windows/build.sh linuxmap

readsb:
	docker build -f linux/Dockerfile.readsb --target out --output type=local,dest=$(DIST)/linux/readsb linux

check:
	shellcheck linux/*.sh linux/tests/*.sh docker/entrypoint.sh docker/test.sh

test: check readsb map
	FEEDER_IMG=$(FEEDER_IMG) linux/tests/run.sh

docker-test: test
	docker/test.sh

# Needs Rust, and cargo-deny for the last step (the licences and sources of the Rust packages).
feeder-test:
	cd feeder && cargo fmt --check && cargo clippy --locked --all-targets -- -D warnings && cargo test --locked && cargo deny check
