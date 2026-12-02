# Fresh box: the whole stack

How to stand up the entire Kokon inference stack on a new machine with a single
NVIDIA GPU: the service (this repository), the llama-swap gateway (pinned,
stock upstream), the image engines (stock upstream, named slots), and the
models (a host-level directory with a provenance convention).

Scope: **one machine, one GPU** (reference host: an RTX 3090, 24 GB).
Multi-GPU, multi-tenant and multi-box layouts are out of scope.

The fork's division of labour: **this repository is the only custom layer.**
Everything else is stock upstream at pinned commits; nothing in this stack is
a fork of an engine.

## The stack

```
Kokon service (this repo: docker image)          browser + MCP
        │  loopback HTTP + token
        ▼
llama-swap gateway (stock, pinned) on 0.0.0.0:8081
        │  the box's ONLY LAN door for model traffic — keyed (one 48-char
        │  box key; /health is the only open path); starts / evicts on
        │  demand; TTL unloads; the only thing that ever stops a model
        │  process (its default process-group signal)
        ▼
engines, all on daemon-assigned 127.0.0.1 ports (${PORT}, from 9100 —
  assigned by sorted model ID, so there is no port table to memorize):
  sd-server (stable-diffusion.cpp, pinned)     the qwen engines + the klein engine
  llama-server (llama.cpp, pinned)             the shared PUP door (all three
                                               image families) + the two creative writers
  vLLM (owner's chat model; two variants, one at a time —
                                               set vllm: "v | vv")  text: qwen3.8-27b · vision: qwen3.8-27b-vision
```

The service speaks only to the **gateway**, never to engines directly: each
pipeline in its config names a gateway alias for its engine and another for
its VLM sidecar (all three image families point their VLM at the same shared
PUP door — task-019). The gateway is the only component that ever starts a
process, and since the 2026-11-05 re-land the only one that ever stops one.
Since the 2026-11-06 one-door cutover the gateway is **keyed** with one
48-char box key: the service presents it on every call
(`externalEngine.apiKey`; a VLM entrypoint that names no key of its own
inherits it), and so does every other client of the box (the owner's phone,
MCP) — a call without the key is a 401, except `/health`. There are no fixed
engine ports anywhere: the daemon assigns every engine a loopback number at
config load and proxies to it (the contract is in the gateway section).
## Host layout

Everything deployment-side lives under one root (reference host: `/home/p/ml`),
outside the repository (non-git):

```
ml/backends/     llama.cpp/             pinned, pure upstream — one shared
                                        build (build/bin/llama-server,
                                        shared-linked: the libggml-*.so sit
                                        beside the binaries)
                 stable-diffusion.cpp/  pinned, pure upstream (290148d);
                                        one sd-server build serves both
                                        image families
                 kokon-vision/          pinned FORK of Acly/vision.cpp
                                        (branch `vision-server`) — the lab's
                                        GGUF vision door (§2); the one
                                        exception to the purity rule (D-037-5)
                 llama-swap/            pinned, pure upstream (v269)
                 hyperqwen-032/         pinned, pure upstream — the vLLM
                                        runtime (a project venv inside)
                 _scripts/              deployment space: the pure boot
                                        scripts (one per gateway model)
                 _configs/              deployment space: llama-swap.yaml
                                        (the config home) + llama-swap.yaml.last-good +
                                        gateway.key (the box key, mode 600 —
                                        never in git, never echoed) +
                                        adding-a-model.md
                 _jobs/                 the window tooling (verification
                                        windows, the daemon-restart job)
ml/frontends/    kokon/                 the service deployment: compose.yaml (+README)
                 openwebui/             the LAN door (accounts)
ml/models/       gguf/   {org}/{Model}/model-<QUANT>.gguf · mmproj-<PRECISION>.gguf
                 sd-cpp/ {org}/{Model}/  engine DiTs + VAEs; upscalers/ stays flat
                 safetensors/  the vLLM weights
ml/__new_mess/   parked cold history: the old wrapper generation (the former
                 llama-swap-deploy/ and sdcpp deploy/ trees, the old OPS
                 notes) — never loaded, never referenced by the live system
ml/__backups/    parked backups (the old bespoke vLLM runtime, out of service)
```

**The stock-tree purity rule:** every non-underscore directory under
`backends/` is a pristine upstream checkout — no deployment scripts, no
configs, no logs, no pid files inside. Everything deployment-side lives in
the underscore directories. (The old layout had a `llama-swap-deploy/`
sibling and per-engine `deploy/` trees *inside* the checkouts; the 2026-11-05
re-land moved all of that out and parked the old generation cold.)

Each model directory carries a `provenance.md`: source org/repo/URL, quant,
license, download date, sha256, converter/imatrix notes. **Provenance is the
record of where a weight came from and what it is; every new model lands with
one.** The directory layout and file naming shown above *are* the convention.
## Prerequisites

Verified on the reference host (Ubuntu 26.04.1 LTS, RTX 3090 24 GB):

| Need | Reference host | Notes |
|---|---|---|
| NVIDIA GPU | RTX 3090, 24 GB | everything on one GPU; the budgets below are measured on it |
| NVIDIA driver + Container Toolkit | driver current; `nvidia-smi` in a container | needed by both the service container and the engines |
| CUDA toolkit | 13.2 (`/usr/local/cuda-13.2`) | for building the engines (sm_86 for the 3090) |
| Go | any recent | builds llama-swap |
| rustup / cargo | rustc 1.98.1 | builds the service (also inside the docker build) |
| Node | 22 | builds the UI (also inside the docker build) |
| Docker + compose | 29.9.1 | runs the service |
| git, cmake, g++, make | — | engine builds |

Disk budget for the models, roughly: the image pipeline (klein + qwen + both
PUP quants + conditioners + VAEs) is about 40 GB; the optional creative models
add another ~35 GB; the owner's chat model is on top (owner-managed). The
per-directory `provenance.md` files carry the exact sizes and hashes — they
are the source of truth, not this table.

## 1. Models

Place everything under `models/` following the convention above. The final
state of this deployment uses:

| Path | Role |
|---|---|
| `sd-cpp/BFL/flux-3-image-klein/model-Q8_0.gguf` | the klein DiT (engine, `kokon-flux-image-3-klein`) |
| `sd-cpp/BFL/flux-3-ae/ae.safetensors` | klein's VAE |
| `sd-cpp/Qwen/qwen-image-2.1/model-Q8_0.gguf` | qwen "full" DiT |
| `sd-cpp/Qwen/qwen-image-2.1-turbo/model-Q4_K_M.gguf` | qwen "turbo" DiT |
| `sd-cpp/MiniMax/minimax-h3-image/` | the H3 picker entry: DiT `model-Q4_K_M.gguf` (+ `Q4_K_S` VRAM fallback), `p-h3-image_text_encoder_int8_convrot.safetensors` (the in-engine TE), `minimax_h3_image_vae_fp16.safetensors` |
| `gguf/MiniMax/MiniMax-H3-Image-PE/` | the H3 PUP: the makers' PE fine-tune as Q4_K_M GGUF (16.5 GB) + `mmproj-f16.gguf` (0.93 GB) — door `kokon-pup-h3-image` |
| `sd-cpp/madebyollin/texture-fix-vae-for-qwen-image-2.1/` | qwen's VAE |
| `sd-cpp/upscalers/` | hires upscalers (flat, by file stem). The **engine** loads these at request time (`--hires-upscalers-dir`; `POST /sdcpp/v1/upscale` and the hires second pass) — this is the only copy that matters. (Builds through 52491bd took the DGL jobs' file-access snapshot before `--hires-upscalers-dir` was added to the policy, so the doors then also named the folder as a `--model-dir`; the upstream ordering fix — #2466, merged `52e1a658` — removed the need, and the box's doors dropped it when they moved to `0915ceba` on 2026-11-30.) The service box keeps none: in the split box the service only sends the name, and its Settings' upscaler list is the engine's own report (task-038) |
| `gguf/BFL/flux-3-image-klein-pup/` | the PUP fine-tune: `model-Q8_0.gguf`, `model-Q4_K_M.gguf`, `mmproj-F16.gguf` |
| `gguf/Qwen/Qwen3-VL-8B-Instruct/` | in-engine conditioner for the qwen engine (`model-Q4_K_M.gguf`, `mmproj-F16.gguf`) |
| `gguf/Qwen/Qwen3-VL-4B-Instruct/` | in-engine conditioner for the klein engine (`model-Q4_K_M.gguf`, `mmproj-Q8_0.gguf`) |
| `gguf/Acly/MobileSAM/MobileSAM-F16.gguf` | the lab's click-select door model (~26 MB; served by the `kokon-vision` door, CPU) |
| `gguf/Acly/BiRefNet-lite/BiRefNet-lite-F16.gguf` | the lab's matte door model (~89 MB; same door) |
| `gguf/zerofata/G4-MeroMero-v2-26B`, `…-31B` | the creative models (optional for the image stack) |

The Acly pair is the GGUF form of the same two networks the lab's in-process
fallback uses as ONNX (Acly publishes both exports, and vision.cpp runs the
GGUFs; §4's ladder explains when each runs). The F16 quants are Acly's own
public releases — no local conversion, provenance as everywhere else.

The gateway's vision entry, **`qwen3.8-27b-vision`**, adds **no new weights**:
it is the owner's chat-model checkpoint served with its vision tower enabled
(same directory, same quant, same download — the provenance is the one the
chat-model runtime's `provenance.md` already records; only the launch differs:
no `--language-model-only`, a shorter context, and the second served name).
It has its own assigned port, but the two share the card: the set
`vllm: "v | vv"` (§3) keeps them mutually exclusive — one process at a
time, a request for either evicting the other.

The PUP fine-tune runs as **one sidecar door** (task-019; renamed in
task-028 to `kokon-pup-flux-image-3-klein` — the door carries the engine
family it was tuned for, one identity per door) at Q4_K_M — the only quant
that fits all three image pairs in 24 GB (the Q8 full door's OOM, measured
2026-11-03, is the constraint) — serving all three families under the
door's id plus the legacy aliases (`q35`, `qwen3vl-8b`), so a family or
flavor switch reloads only the engine, never the sidecar. Task-028 step 4
registers two more doors on the box — Qwen's own PE fine-tunes, one per job
mode (`kokon-pup-qwen-image-2.1-t2i` text-only, `kokon-pup-qwen-image-2.1-i2i`
with mmproj) — and the qwen sets now carry them as the mode-exclusive group
`(p | pt | pi)`; the mode-routed cutover has **landed** (task-028 done,
the owner's ADOPT-NATIVE-ON verdict): the qwen pipelines call the native
doors (the VLM section below) and klein keeps the BFL door.

The **H3 PE door** (`kokon-pup-h3-image`) is different in one way that the
matrix encodes: at Q4_K_M + mmproj it is a **~17–19 GB resident**, and the
H3 DiT (~21 GB bare) cannot sit beside it on a 24 GB card — so the two are
each their own **bare set** (`h3`, `h3p`), and a H3 Prompt+ job makes two
gateway requests in sequence (PE, then DiT), the matrix evicting between
them (engineering notes, "The eviction dance"). One door serves both
t2i and edit: the PE is a native VLM, and the request shape (system +
task vs the makers' one-user-message edit assembly) is mode-driven, not
door-driven — the H3 picker entry names the PE for **both** `vlm` and
`vlmVision`. Two deployment pins: on a **split box** (the service without
`nvidia-smi`) the service's config carries `vramOverrideMib` (the
accelerator's total) so the planner is not blind; and on the 52491bd-and-up
generation of the sd-cpp build the DiT scripts pass `--cors-origins`
with the gateway's public host (that generation's origin gate 403s any
other
`Host` — the gateway preserves the client's), which older builds simply
ignore. The PE's GGUF carries no MTP module, so the door runs without
speculative decoding.

Downloads: follow each directory's `provenance.md` on the reference host
(source, converter, hash). Verify sha256 after every download; a model is not
"downloaded" until its hash checks.

## 2. Engines (stock upstream, named slots)

Four pinned upstream checkouts under `backends/` — **none is modified** (the
purity rule above) — plus one pinned **fork**, `kokon-vision/` (below): the
lab's vision door is the single exception to the stock-tree rule, and it is
the project's only custom inference layer in that whole stack (D-037-5). The
boot scripts in `backends/_scripts/` are the only
thing between the gateway's models and these trees; **every one of them
takes its port as `$1`** — the daemon hands it the number `${PORT}` assigned
at config load (the gateway section), so no script and no config line ever
names a port.

**stable-diffusion.cpp** at a pinned master commit (one `sd-server` build
serves both image families):

```sh
# verified: reference host (task-002). Submodules populated by copying from a
# sibling checkout when git-lfs/network is awkward; a plain
# git clone --recurse-submodules works too.
git clone https://github.com/leejet/stable-diffusion.cpp backends/stable-diffusion.cpp
cd backends/stable-diffusion.cpp && git checkout 290148d
cmake -B build -DBUILD_SHARED_LIBS=OFF -DBUILD_KLEIN=ON -DGGML_SYCL=OFF \
      -DCUTLASS_DIR="$PWD/thirdparty/cutlass" \
      -DCMAKE_CUDA_ARCHITECTURES=86 -DCMAKE_CUDA_COMPILER=/usr/local/cuda-13.2/bin/nvcc
make -C build -j12 sd-server    # ~6 min on the reference host
```

The exact engine invocations (verified; the `serve-kokon-*.sh` scripts
preflight their model files and `exec` this binary — the daemon's tracked
process *is* the engine):

- **klein** (port from `$1`): `sd-server --listen-ip 127.0.0.1 --listen-port "$1"
  --diffusion-model models/sd-cpp/BFL/flux-3-image-klein/model-Q8_0.gguf
  --llm models/gguf/Qwen/Qwen3-VL-4B-Instruct/model-Q4_K_M.gguf
  --llm_vision models/gguf/Qwen/Qwen3-VL-4B-Instruct/mmproj-Q8_0.gguf
  --vae models/sd-cpp/BFL/flux-3-ae/ae.safetensors
  --hires-upscalers-dir models/sd-cpp/upscalers
  --flash-attn on --sage-attn --eager-load --max-vram 0 --rng cuda`
- **qwen** (port from `$1`; one process; the variant picks the DiT): turbo →
  `qwen-image-2.1-turbo/model-Q4_K_M.gguf`, full → `qwen-image-2.1/model-Q8_0.gguf`;
  conditioner `Qwen3-VL-8B-Instruct` (Q4_K_M + mmproj-F16); VAE the
  texture-fix one. Same flag set as klein.
- **H3** (port from `$1`): `sd-server --listen-ip 127.0.0.1 --listen-port "$1"
  --diffusion-model models/sd-cpp/MiniMax/minimax-h3-image/model-Q4_K_M.gguf
  --llm …/p-h3-image_text_encoder_int8_convrot.safetensors
  --llm_vision …/p-h3-image_text_encoder_int8_convrot.safetensors
  --vae …/minimax_h3_image_vae_fp16.safetensors
  --sigmas minimax-h3-image --steps 6 --scheduler euler --cfg 1
  --offload-to-cpu --max-vram 24` — the card's recipe as launch defaults
  (6 NFE, no CFG, the PDD sigma schedule), plus `--cors-origins` for the
  origin gate (the 52491bd generation and up; above).
- **the H3 PE** (port from `$1`): `llama-server -m
  models/gguf/MiniMax/MiniMax-H3-Image-PE/MiniMax-H3-Image-PE.Q4_K_M.gguf
  --mmproj …/MiniMax-H3-Image-PE.mmproj-f16.gguf --jinja --reasoning on
  -c 65536 --image-min-tokens 1024 -ngl 99 --temp 1.0 --top-p 0.95 --top-k 20`
  — the card's row, sized for the card's 16-reference maximum (measured
  41.3k prompt tokens at the max, 042), no speculative decoding (the GGUF
  carries no MTP module).

**llama.cpp** — one shared build serving the PUP sidecar and the creative
writers (`build/bin/llama-server`). The reference host's build is
**shared-linked** (the `libggml-*.so` live in the build's bin directory,
beside the binaries), so every boot script exports
`LD_LIBRARY_PATH` at that directory — the binary's baked RUNPATH predates
the tree's location in `backends/`:

```sh
# verified: reference host (Oct-14 tree, commit 529ac893e). cmake Release,
# GGML_CUDA=ON, CUDA arch 86, shared libs; the PUP needs vision (mmproj)
# and --jinja.
git clone https://github.com/ggml-org/llama.cpp backends/llama.cpp
cd backends/llama.cpp && git checkout 529ac893e
cmake -B build -DCMAKE_BUILD_TYPE=Release -DGGML_CUDA=ON \
      -DBUILD_SHARED_LIBS=ON -DCMAKE_CUDA_ARCHITECTURES=86
cmake --build build --config Release -j12 --target llama-server
```

**kokon-vision** — the lab's vision door (task-037). The engine is
`vision-server`, the HTTP server for Acly's **vision.cpp** (MIT; the author
of the lab's two model exports) built from the project's pinned fork
(`backends/kokon-vision/`, branch `vision-server`, upstream
[Acly/vision.cpp#25](https://github.com/Acly/vision.cpp/pull/25) — if it
merges, pin upstream instead; the binary and the contract are the same).
The stock library is self-contained ggml (CPU + Vulkan, deliberately no
CUDA); the fork adds only the server, its JSON layer, and tests. The CPU
build (the standing variant on a vLLM-resident box — zero VRAM, D-037-12):

```sh
# verified: reference host (2026-11-22). cmake Release, no CUDA, the ggml
# backends dynamic (the Vulkan .so loads only with -b gpu).
git clone https://github.com/iamskeole/vision.cpp backends/kokon-vision
cd backends/kokon-vision && git checkout vision-server
cmake -B build -DCMAKE_BUILD_TYPE=Release -DGGML_BACKEND_DL=ON -DGGML_NATIVE=OFF
cmake --build build --config Release -j12 --target vision-server
```

`serve-kokon-vision.sh` preflights the two model files and `exec`s
`build/bin/vision-server -l 127.0.0.1 -p "$1" -b cpu -m
<…>/MobileSAM-F16.gguf -m <…>/BiRefNet-lite-F16.gguf`. The server loads both
models **before it opens the listener, so `/health` 200 is the readiness
gate** (no 1-token probe exists — it serves no `/v1/*`); routes: `POST /sam`
(point or box → four masks + IoUs) and `POST /birefnet` (image → matte),
JSON, base64 PNG in/out. Boot is ~0.5 s cold; it idles ~334 MB RAM and
peaks ~1.5 GB during a matte. The registry entry is **resident**
(`ttl: 86400`) and a member of **every** set (`& kv`, the sidekick pattern —
§3), so a lab click never evicts a GPU job and no GPU job evicts it; the
daemon boots it on the first request after a box restart. The `-b gpu`
variant (Vulkan) is a documented one-word flip in the boot script for a day
when vLLM's KV leaves a couple of hundred MiB free — the server's
per-request budget check turns any overflow into a clean 503, never a
starvation of the resident LLM.

The PUP sidecar is a plain `llama-server` (OpenAI-compatible, with vision).
The door is `serve-kokon-pup-flux-image-3-klein.sh` (task-028: renamed from
the shared `kokon-pup` — one identity per door): the BFL PUP fine-tune at
Q4_K_M + mmproj-F16 on its `$1` port (daemon-assigned), `--ctx-size 8192`, thinking
off (`--jinja --chat-template-kwargs '{"enable_thinking":false}'`), image
clamps `--image-min-tokens 1024 --image-max-tokens 4096` (the processor is
patch-16/merge-2 — one visual token per 32×32 px; the fine-tune's mmproj
metadata carries no pixel limits, so these flags set the window), default
sampling = the base model's official non-thinking general row, and the
`--alias` names — the door's id plus the legacy `q35`/`qwen3vl-8b` — so the
single process answers every client family. The
creative writers (`serve-g4-meromero-v2-26b.sh` / `-31b.sh`) are the same
binary, each taking its daemon-assigned port as `$1` (9100/9101 on this box
— the alphabetical contract in the gateway section).

**hyperqwen-032** — the owner's chat-model runtime: a stock upstream
vLLM-based tree with a project venv (reference host: python 3.14). The two
vLLM boot scripts (`serve-qwen3.8-27b-text.sh` / `-vision.sh`) `exec`
`venv/bin/vllm serve` with **the owner's final calibration** — the scripts
are the record of those parameters; this doc deliberately does not restate
them, and nothing in this stack re-tunes them.
## 3. Gateway (llama-swap, pinned)

**llama-swap v269** (tag `9fbc47c`), pristine upstream, built from its
Makefile:

```sh
# verified: reference host (task-001)
git clone https://github.com/mostlygeek/llama-swap backends/llama-swap
cd backends/llama-swap && git checkout v269 && make   # -> build/llama-swap-<goos>-<goarch>
```

The deployment lives in the two underscore directories (purity rule):
`_configs/` — `llama-swap.yaml` (the config home),
`llama-swap.yaml.last-good`, `gateway.key`, `adding-a-model.md` — and
`_scripts/` (the boot scripts). The daemon runs as
a **systemd user unit** (`ml-llama-swap`):

```
ExecStart=…/backends/llama-swap/build/llama-swap-linux-amd64 \
          -config …/backends/_configs/llama-swap.yaml -listen 0.0.0.0:8081 -watch-config
```

The wildcard bind is deliberate: after the one-door cutover (2026-11-06)
this port is the box's **only** LAN door for model traffic (the phone and
any other device reach the models through it; the kokon UI on `:39152` and
the owner's phone proxy on `:18021` are the only other exposed listeners,
and they route onward to the gateway). Every model-side listener stays
`127.0.0.1`-only.

**Keyed: one admission key.** The config carries a top-level `apiKeys:`
list — one 48-char box key on this box; the key's home is
`_configs/gateway.key` (mode 600, never in git, never echoed). Every
model-routed path demands it — `/v1/models`, `/upstream/*`, `/running`,
`/unload`, the UI and the `/logs` rings (`Authorization: Bearer <key>`,
Basic or `x-api-key` also accepted) — while `/health` (and `/wol-health`)
stay open. The key is a **door ticket, not an engine secret**: the
reverse proxy forwards the client's `Authorization` header verbatim to
engines that have no auth of their own (llama-server, sd-server, and this
box's keyless vLLM), so the key is inert past the gateway. The daemon
builds its auth middleware from the config on every load, so a key change
takes effect on the next hot reload — but a reload is a whole-box engine
reset (below), so a key change is a window like any other config change.
Every client of the box holds a copy of the key: the service
(`externalEngine.apiKey` in its volume config; a VLM entrypoint with no
key of its own inherits it), the owner's phone, MCP.

**Pure boots, no `cmdStop`.** Every `cmd` is a small POSIX script that
preflights (model files present, its port free) and `exec`s the engine: the
daemon's *tracked* process **is** the engine, nothing else. v269 starts
every cmd in its own process group (`Setpgid`), so the daemon's **default
stop** — SIGTERM to the group, SIGKILL after the model's `unloadTimeout` —
reaches the engine's children (vLLM's `EngineCore` included) and is the
**only** unload path on this box. Measured in the 2026-11-05 re-land window:
vLLM 4 s fired→exit, llama.cpp 2 s, VRAM back to ~1 MiB in both; the
`unloadTimeout`s (240 s vLLM, 120 s the rest) are backstops, not the observed
behavior. No script on this box kills or evicts anything the router tracks —
**the router is the sole eviction authority**.

`llama-swap.yaml`: `startPort: 9100` (the base of the **port assignment for
every** model — the contract below), `healthCheckTimeout: 1200` (a cold
20-GB-plus load can take that long — vLLM once took ~16 min),
`globalTTL: 0` (per-model TTLs decide — 600 s the kokon models, 300 s the
writers), `logLevel: info`, `logToStdout: both`, the `apiKeys:` block
above, and one entry per model (`proxy`, `cmd`, `checkEndpoint`, `ttl`,
`unloadTimeout`, capabilities) — **every `cmd` and every `proxy` uses the
`${PORT}` macro, so the config names no port at all**:

| model | engine | port | in a set |
|---|---|---|---|
| `creative-fast` | llama.cpp (G4 26B, MTP) | 9100 | `small` |
| `creative-slow` | llama.cpp (G4 31B, MTP) | 9101 | `small` |
| `kokon-flux-image-3-klein` | stock sd-server (FLUX.3 Klein) | 9102 | `klein` |
| `kokon-pup-flux-image-3-klein` | llama-server (klein's PUP door, three names) | 9103 | **all three image sets** |
| `kokon-pup-qwen-image-2.1-i2i` | llama-server (Qwen PE-I2I PUP door, Q4_K_M + mmproj) | 9104 | `qwen-t`/`qwen-f` group |
| `kokon-pup-qwen-image-2.1-t2i` | llama-server (Qwen PE-T2I PUP door, Q4_K_M, text-only) | 9105 | `qwen-t`/`qwen-f` group |
| `kokon-qwen-image-2.1-full` | stock sd-server (Qwen-Image 2.1 full) | 9106 | `qwen-f` |
| `kokon-qwen-image-2.1-turbo` | stock sd-server (Qwen-Image 2.1 Turbo) | 9107 | `qwen-t` |
| `kokon-vision` | vision-server (fork; MobileSAM + BiRefNet GGUF, CPU) | 9108 | **every set** (`& kv`) |
| `qwen3.8-27b` | vLLM (text) | 9109 | `vllm` |
| `qwen3.8-27b-vision` | vLLM (vision tower on; own port, second served name) | 9110 | `vllm` |

2026-11-23 (task-037 P2): the `kokon-vision` lab door joins the matrix (CPU,
resident, member of every set — §2's fork + §3's `kv`). It sorts after
`kokon-qwen-image-2.1-turbo`, so the vLLM pair shifted 9108/9109 →
9109/9110; the kokon engines and the PUP doors did not move.

2026-11-06: the three kokon ids were renamed to their boot-script names
(`kokon-turbo` → `kokon-qwen-image-2.1-turbo`, `kokon-full` →
`kokon-qwen-image-2.1-full`, `kokon-klein` → `kokon-flux-image-3-klein`;
`kokon-pup` already matched) so registry id == script name. The
alphabetical map shifted with the rename: klein 9103→9102, pup 9104→9103,
full 9102→9104; turbo's 9105 and the vLLM pair's 9106/9107 did not move.
2026-11-12 (task-028): `kokon-pup` → `kokon-pup-flux-image-3-klein` — the
door carries the engine family its PUP was tuned for (gateway id ==
`--alias` == the service's `vlm.model` field == boot-script name, all one);
still fourth alphabetically, so the port (9103) did not move, and the legacy
aliases `q35`/`qwen3vl-8b` remain as extra names on the same door.
2026-11-12 (task-028 step 4, additive): the two Qwen-native PE PUP doors
(`…-i2i` / `…-t2i` — Q4_K_M GGUFs of `Qwen/Qwen-Image-2.1-PE-*`, the
fine-tunes Qwen released for this DiT) joined the registry; they sort
between the BFL door and the qwen engines, so full/turbo and the vLLM pair
each shifted +2 (9106/9107, 9108/9109) while klein (9102) and the BFL door
(9103) did not move. The qwen sets widen to `qt & (p | pt | pi)` /
`qf & (p | pt | pi)` — a mode-exclusive group: exactly one PUP door per
qwen state (two 9B pups can never co-reside with the engine on 24 GB),
named by the job's VLM call. After the cutover the service names `pt`/`pi`
for the qwen pipelines (PE-T2I / PE-I2I, per job mode) and `p` (the BFL
door) for klein.

**The port contract (a v269 property — nothing to memorize).** The daemon
assigns the next number from `startPort` to the models **with their IDs
sorted alphabetically** at config parse (`macros.go` collects the map keys
and `sort.Strings` them) — so the table above is the whole story, it is
deterministic per config version, and neither the config nor any script
carries a port. Adding a model whose ID sorts *before* an existing one
shifts that existing model's number — harmless: only the gateway knows the
map, a reload re-boots on the new number, and the journal prints the number
actually in use on every boot (`… Health check passed on
http://127.0.0.1:9103/…`).

and the **routing block** (the matrix router, v269):

```yaml
routing:
  router:
    use: matrix
    settings:
      matrix:
        vars:
          k: kokon-flux-image-3-klein
          p: kokon-pup-flux-image-3-klein # the BFL PUP door (renamed, task-028) — klein's
          pt: kokon-pup-qwen-image-2.1-t2i   # native PUPs (task-028 step 4); the qwen
          pi: kokon-pup-qwen-image-2.1-i2i   # sets carry the group (p | pt | pi), one
          qt: kokon-qwen-image-2.1-turbo     # door per state, named by the job's VLM call
          qf: kokon-qwen-image-2.1-full
          v: qwen3.8-27b        # a family or flavor switch still reloads
          vv: qwen3.8-27b-vision # only the engine, never the running door
          cf: creative-fast
          cs: creative-slow
          kv: kokon-vision      # the lab's vision door — member of EVERY
                                 # set (the sidekick pattern): it co-resides
                                 # with whichever job runs, claims zero
                                 # VRAM, and is never evicted by any set
        sets:
          klein:  "k & p & kv"
          qwen-t: "qt & (p | pt | pi) & kv"
          qwen-f: "qf & (p | pt | pi) & kv"
          small:  "(cf | cs) & kv"
          vllm:   "(v | vv) & kv"   # the two vLLM variants never coexist
```

Three rules: a **set** declares which models may co-reside; it never starts
anything (a request starts *only* the requested model — the klein pair forms
from the kokon job's two gateway calls, VLM request then image request, and
stays co-resident because both are in `klein`). A request for a model **keeps
every running model that sits in some set containing it and evicts the rest**
(cheapest first, `evict_costs`, default 1). A model that is a **leaf of no
set at all** is an *orphan*: a request for it evicts *everything* running —
and since the one-door cutover **no model on this box is an orphan**: the
vLLM variants, which used to be (the pre-cutover shared-port orphan
convention), now sit in their own set, **`vllm: "v | vv"`**. That set is a
disjunction the matrix solver can never satisfy with both sides (a state
carries one value per variable), so the two variants — 24 GB each, one card
— **never coexist even though they now have distinct ports**: a request for
either first stops the resident other with the daemon's group signal and
reclaims the whole card, and (the part that matters) the daemon's **FIFO
scheduler** (in stock since v225; the default, no config needed) **defers
that request while any evict target is still handling one** — journal (debug
level): `queuing request for model … (would evict in-flight process)` — and
re-evaluates on every completion. An in-flight request is never interrupted;
the evictor waits. (A disjunction like this is the general tool for any
never-coexist pair; the `small` set is the other instance of it.) The sets:

- `klein: k & p` — the klein engine plus the shared PUP door. A klein
  request evicts everything else, vLLM included: the card holds one heavy
  job, the job runs, and the chat model comes back when a request for it
  reclaims the card (warm boot ~60–90 s).
- `qwen-t` / `qwen-f` — each qwen flavor is its engine plus **one** PUP
  door from the group `(p | pt | pi)`: the BFL door `p` (what the current
  service calls) or one of the two Qwen-native PE doors — `pt` for t2i
  jobs, `pi` for image-grounded jobs (task-028: the PE fine-tunes). The
  group is a disjunction the solver satisfies with exactly one door per
  state (the two 9B pups can never co-reside with the engine on 24 GB),
  so a qwen request evicts everything else **except the door it names** —
  a family or flavor switch stays an engine-only reload, and a *mode*
  switch (t2i ↔ i2i) reloads one 5.6 GB door (page-cache-warm after the
  first). The two flavors never mix.
- `small: cf | cs` — one creative writer; the two writers never share the
  card (26B + 31B > 24 GB), and a creative request evicts vLLM and any image
  pair too.
- `vllm: v | vv` — the two vLLM variants, one process per card. The text
  variant is what the box chat runs on; the vision variant is available for
  vision work on demand, at the cost of a full chat-model restart
  (~60–90 s warm). Their identity is the `--served-model-name` in the
  process argv, never the port (the boot scripts are model-aware).

**Hot reload and the last-good copy.** `-watch-config` polls the file every 2 s.
A **successful** edit is a hot reload: the daemon atomically swaps in a new
server built from the new config and shuts the old one down — **that stops
every loaded model** (vLLM included), and nothing auto-revives until the
next request. Two footguns, both observed on this box (task-022): the reset
is **whole-box even when the edited model isn't loaded** — an in-flight
stream gets one 200-with-empty-body and the client retries — and the daemon
**never re-seeds `.last-good` itself** on a reload; that file is manually
maintained. So: batch config changes into one edit; a window that changes
the config owns the whole sequence (swap atomically → wait for the reload →
re-seed `.last-good` → re-boot what the box needs → **marker last**). A
**failed** parse is ignored and the old config stays live.
`llama-swap.yaml.last-good` is a byte copy of the last
validated-and-deployed config: after every deliberate change
`cp llama-swap.yaml llama-swap.yaml.last-good`, and a window asserts the two
md5s match at start and end. Rollback = restore the last-good copy (the
2-s poll reloads it; loaded models stop, then re-boot on demand).

**Logs in the journal.** `logToStdout: both` copies every log stream (proxy,
upstream — every engine's own stdout/stderr — and http) to the daemon's
stdout, which is the systemd user journal:

```sh
journalctl --user -u ml-llama-swap -f     # follow everything
```

The `:8081/logs` ring buffers (100 KB per stream) keep working regardless
(behind the key, like the rest of the API). A daemon restart (the
`_jobs/restart-daemon.sh` shape: explicit UNLOAD of whatever is loaded,
`systemctl --user restart`, then a **handover gate** — old process gone +
the new pid owns `:8081` + `/health` 200 — before any request is sent: a
request sent during the bind handover can land on the dying old listener
and come back empty) is needed only when the daemon binary itself changes;
config *and key* changes take effect on the plain hot reload.

**Manual boots (the one sanctioned out-of-band path).** The daemon can see
and stop only the processes it started. Anything booted outside it is
invisible to the router — and since the one-door cutover there is no other
door: a manual boot holds the card, gateway requests for another model queue
behind it (FIFO deferral) or fail, and the gateway **never** kills a manual
boot. That is by design: a manual boot is a **human reclaiming the card**,
and only the human decides when it stops (the pre-cutover convention — "go
talk to the manual port directly" — died with the fixed ports; the gateway
is now the only front). The boot scripts' **adopt** branch still matters in
one place: after a daemon restart (or a config reload that re-resolved
ports) a healthy engine the daemon no longer tracks may be sitting on its
*same assigned port* (the number is deterministic per config version); a
request for it re-attaches to the surviving process instead of
double-launching.

Before any live use: `…/llama-swap-linux-amd64 -config …/llama-swap.yaml
-validate` (validates and exits: "N model(s), 0 peer(s)").
## 4. The service (this repository)

The image is **published by the repository's CI** to
`ghcr.io/iamskeole/kokon-ee` on every push to `main` (tags `multiuser-<short sha>`
and `latest`). The package is public, so a fresh box just pulls it — no ghcr
login, no build:

```sh
docker pull ghcr.io/iamskeole/kokon-ee:multiuser-<short sha>   # or :latest
```

Build-from-source remains the verifiable route (the two-stage `docker/Dockerfile`
builds the UI, then `kokon-service` release; the engines and models are **not**
in the image):

```sh
# same name and tag convention CI publishes: multiuser-<short commit>
git clone https://github.com/iamskeole/kokon-ee kokon-ee && cd kokon-ee
docker build -f docker/Dockerfile -t ghcr.io/iamskeole/kokon-ee:multiuser-<short sha> .
```

Deploy it with a compose file (the live dev one is `frontends/kokon-ee/compose.yaml`
on the reference host; the family box's prod one is `docs/service-on-prod-box.md`):

```yaml
services:
  kokon-ee:
    image: ghcr.io/iamskeole/kokon-ee:multiuser-<short sha>
    container_name: kokon-ee
    restart: unless-stopped
    network_mode: host          # the service binds 127.0.0.1 and drops
                                # foreign source addresses: host mode is deliberate
    volumes:
      - ./data:/data            # gallery + projects DB, service token, lab models, logs
      - ./config:/config        # settings (config.json: the gateway address + key)
      - ./gallery:/gallery      # saved images
```

No GPU reservation: inference never runs inside this container — the engines
run on the engine box behind the gateway (where the box *is* the engine box, the
gateway sits on 127.0.0.1 behind it; the in-process lab models are CPU-only
where there is no accelerator).

Ports: **39152** web UI (password), **39151** token API (host loopback; the
MCP server reads the token from `/data/service.json` in the container).

A fresh box has no web password yet, so the UI answers but sign-in refuses
until one is set: `docker exec -it kokon kokon-service --set-password` (asked
twice on a terminal, or one line from stdin: `docker exec -i ... < file`).
The running service picks it up within a few seconds without a restart (the
clean-slate setup on the reference host, 2026-11-23); every browser then signs
in with it, and it changes the same way.

The container's `/config/config.json` (schema 20) is the external-engine
configuration: the service's `externalEngine` points at the **gateway**
(`http://127.0.0.1:8081/upstream` — alias, not port) and **presents the box
key** (`externalEngine.apiKey`; a VLM entrypoint that names no key of its own
inherits it — the service's gateway client and all its VLM entrypoints sit
behind the same keyed door), and each pipeline names its engine alias, its
VLM entrypoint and the prompt bundle the VLM applies:

- engine aliases: `kokon-flux-image-3-klein`, `kokon-qwen-image-2.1-turbo`,
  `kokon-qwen-image-2.1-full` (renamed to the boot-script names 2026-11-06 —
  the service config's `models[]` and `externalEngine.model` carry the same
  ids; the `gateway` base plus the `model` id *is* the engine URL the
  service's client calls)
- VLM: the PUP door `kokon-pup-flux-image-3-klein` (one llama-server
  process, the BFL PUP at Q4_K_M, the door's id as primary `--alias` plus
  the legacy `q35`/`qwen3vl-8b` names): every entry — klein and both qwen
  flavors — speaks the same id in its `vlm` block (task-028: one identity
  per door; task-019 made it the single shared process) — a family or
  flavor switch reloads only the engine, never the door. In 0.12 the
  area/Expand Prompt+ rides
  this same door in external mode: the service sends the area/expand request
  (Kokon's own prompts, the image included) to the pipeline's VLM, and its
  answer becomes the prompt the image job runs on (in default mode the same
  request shape goes to the in-engine LLM instead). **Schema 14** (task-028
  step 5) adds an optional second door, `vlmVision`, to `externalEngine` and
  each `models[]` entry: t2i jobs keep calling `vlm`, and every
  image-grounded mode (edit, area, outpaint, multi-reference, compose) calls
  `vlmVision` when named — an image part never goes to a door without a
  processor, routing is the guard. The qwen doors are the PE fine-tunes
  (`kokon-pup-qwen-image-2.1-t2i` text-only, `kokon-pup-qwen-image-2.1-i2i`
  with its mmproj): their answers are a reasoning block plus a JSON envelope
  (`rewritten_prompt` and a size suggestion the job view records without
  letting it win the size argument), decoded in `vlm.rs`, with one warm
  retry out of contract and the raw answer kept, noted. Their prompt text is
  the fine-tune's own `system_prompt.txt` files, a third-party contract
  asset that ships in the data-dir bundle (`assets/pup-qwen-native/`: a
  `manifest.json` plus the two prompt files and a `LICENSE` — never in the
  repo, never in logs). The A/B verdict (task-028 step 6) landed as
  **ADOPT-NATIVE-ON**: the qwen pipelines name the native doors in `vlm` /
  `vlmVision` (thinking on); rollback is the same flip back to the shared
  BFL door
- **`visionEngine`** (schema 16, task-037 P3): `{gateway, apiKey, door}` —
  the lab's vision door as the service sees it: the same gateway base and
  key as `externalEngine` (it names no separate door), and `door` = the
  matrix model id (`kokon-vision`). Named and answering → the lab's models
  run **on the door** (below); named but not answering → a plain error, no
  fallback; not named at all → the serving box runs the in-process ONNX
  copies (the single-box mode). Absent or partial in older schemas migrates
  cleanly (the service upgrades the file to 16 on save).
- prompt bundles: the committed asset bundles (`pup`, the BFL contract set, and
  `pup-qwen`, Kokon's own PE prompts) are embedded in the service and
  materialised into the deployment's data dir (`/data/assets/`) at start — a
  fresh box needs nothing. The native and makers' bundles (schema 14,
  `assets/pup-qwen-native/`, `assets/pup-h3/`) are third-party text and are
  never embedded: the operator places them in the same folder. The service
  reads the data dir per job and never overwrites a folder it finds there,
  so a dropped-in replacement applies to the next job

The service trusts the box's own data over its own defaults (task-046
audit, D-046-1): `vramOverrideMib` (§1) keeps its VRAM planning from being
blind, a model row's `measuredPeakMib` exempts that model from the 16
GB-era token budget (engineering notes, "Resolution and upscaling
policy"), and the door's declared `/capabilities` limits clamp the plan's
maximum side before a job is sent — the operator sized their door, and the
job's notes say so when the clamp binds. Upscalers on the current build
run as DGL jobs on the door (task-047): `externalEngine.upscalersDir`
names the door's own `--hires-upscalers-dir` folder (builds through
52491bd forced the door to name it as a `--model-dir` too — their DGL
file-policy snapshot predated the upscaler directory; the upstream fix
#2466 removed the need, and the box moved to `0915ceba` on 2026-11-30
with the stopgap retired), and an enlargement without a named folder
falls back to Lanczos with a note that says why. A cold
door, or one that reports no limits, is planned from the model row exactly
as before.

The lab's two models (click-to-select **MobileSAM**, matte
**BiRefNet-lite**) run on a **ladder** the service walks per request
(task-037 P3; `GET /api/v1/segment` and `/api/v1/matte` report where each
sits — `installed`/`door`/`doorConfigured`):

1. **the door** — if `visionEngine` names a matrix model (`kokon-vision`,
   §2/§3) and it answers `/health`, both models run there: the stock
   GGUFs on the accelerator's gateway, on CPU (zero VRAM, never evicts
   vllm), over the already-configured gateway base + key. A split box with
   no model files at all runs the whole lab this way.
2. **in-process on the serving box** — when the door is not named or is
   down, the service runs its own ONNX copies (BiRefNet-lite 224 MB, the
   same download as before, lands in the data volume's
   `sdcpp/models/matting/`; MobileSAM ~45 MB, `sdcpp/models/segment/`) on
   CPU in the service process: `POST /api/v1/segment/encode|predict`,
   `POST /api/v1/matte`. A box with neither files nor an answering door
   downloads its own copy on first use in the same session (the single-box
   mode) and then runs it in-process.
3. **a plain error** — a door named but down and no local files: the lab
   says so ("…engine is not answering (the accelerator's door is down)")
   instead of failing mysteriously. **There is no fourth rung:** the
   in-browser onnxruntime-web copy — the stock 0.12 default — was removed
   from the app in task-037 P3 (D-037-13): the browser is a thin client
   that sends no image bytes and never runs a model; the box (door or
   in-process) does. The earlier split-box relay (task-036) is gone from
   the code — the door *is* its successor, built on stock vision.cpp.

Nothing about the lab's models touches the generation engines — the
lab's DiT-touching operations (Quality cut-out, Blend, Expand, painted-area
edits) ride the same sdcpp job API as everything else.

A down sidecar **hard-fails the job** (no silent raw-prompt fallback): the
VLM is part of the quality contract, not an optional garnish.

## 5. Verification (fresh box)

1. **Gateway**: `curl 127.0.0.1:8081/health` is 200 (the one open path);
   **the keying**: `curl 127.0.0.1:8081/v1/models` is 401 with no key and
   200 with `Authorization: Bearer <the box key>`; `journalctl --user -u
   ml-llama-swap` shows the config load; `GET /running` (keyed) lists
   in-state models (state `"ready"` once the model's health check passes).
2. **One-token probes** — the readiness check everywhere in this stack
   (`/health` lies while models load; a 1-token completion does not):
   `GET /upstream/<model>/<path>` **pins** the model and **holds** through
   its load (the request blocks until the health check passes — the canary
   pattern; the job scripts use long timeouts for this reason); a 1-token
   `POST /v1/completions` per llama.cpp sidecar — the BFL klein hybrid is
   the exception: it has **no** `/v1/completions` (its LLM loads only as
   the prompt conditioner; a clean 404 is the healthy answer), and its
   readiness proof is a real image job: `POST /upstream/kokon-flux-image-3-klein/sdcpp/
   v1/img_gen` → poll `GET …/sdcpp/v1/jobs/<id>` → a PNG back; `GET
   /upstream/<model>/sdcpp/v1/capabilities` on each sd-server after a
   request has started it; `POST /api/models/unload/<model>` is the explicit
   stop (it blocks until the process actually exits — the number of seconds
   it took *is* the stop-propagation measurement).
3. **One job per family** through the service UI (39152): a klein edit and a
   qwen text-to-image. Both must land in the gallery, and the journal must
   show the matrix decisions, e.g.
   `matrix: model=kokon-qwen-image-2.1-turbo starting` (info level; at
   debug level the same line carries `set=`, `dsl="qt & (p | pt | pi)"`,
   `evict=[…]`, `target=[kokon-pup-flux-image-3-klein kokon-qwen-image-2.1-turbo]` and
   `cost=…`) — that line is the proof the
   matrix router (not the groups fallback) is what decided, and `… Health
   check passed on http://127.0.0.1:<port>/…` marks each boot. The
   scheduler's own deferral lines are Debug-level: `logLevel: debug` in a
   *candidate* config (never the live one) shows `queuing request for model
   … (would evict in-flight process)`.
4. **Idle unload**: after 600 s (kokon models) / 300 s (creative writers)
   without requests the assigned ports go quiet (TTL); the next request
   re-boots on the same number (warm, page-cached).
5. **The PUP door** (task-019, renamed task-028): `GET /upstream/kokon-pup-flux-image-3-klein/v1/models`
   lists the door's three names (the id plus the legacy aliases); a klein job and a qwen job back-to-back keep the
   **same** sidecar pid resident — the journal shows
   `evict=[kokon-flux-image-3-klein]` and
   `evict=[kokon-qwen-image-2.1-turbo]` (the engines only), never the door.
6. **The lab** (signed-in browser on 39152, never the token): `GET
   /api/v1/segment` and `/api/v1/matte` each report their rung — a
   door-configured box: `{"door":true, "doorConfigured":true, …}`; a
   single box after its first-use download: `{"installed":true,
   "doorConfigured":false}`. The lab's Select works (a click returns
   masks — the journal shows the door's `[vision-server] POST /sam → 200`
   when the door serves it, or the service's `selection predict` line when
   it does), and the matte (a Fast sticker) returns a PNG. A fresh box
   with a door but no local files should pass this with zero model bytes
   in its data volume — the whole lab over the wire.
## 6. Operations

- **A config swap stops every loaded model** (a successful reload shuts the
  old server down; nothing auto-revives anything — the daemon is pure
  on-demand). The reset is **whole-box even when the edited model isn't
  loaded** (every loaded engine stops; an in-flight stream gets one
  200-with-empty-body and the client retries), and the daemon **never
  re-seeds `llama-swap.yaml.last-good` itself** — which is why a window
  does. Plan live config changes as a *window*: batch the changes into one
  edit, swap atomically (`cp … .new && mv -f` — the 2-second poll can read a
  half-written file), re-seed `llama-swap.yaml.last-good`, wait for the
  `configuration reloaded` journal line, re-boot what the box needs, and
  write the DONE/FAIL marker **last** (the marker means "the runtime is
  back"). The box's windows live in `backends/_jobs/`: a setsid'd job
  script (self-deadline), a second setsid'd backstop watcher (hard cap;
  fallback digest + best-effort restore + forced FAIL), and `wait-marker.sh`
  as the blocking wait.
- **The vLLM boot scripts are model-aware** (the owner's final calibration —
  the scripts are the record of the parameters): "is this process *my*
  model?" is answered by the served name in the process argv, never by the
  port (the two variants have distinct assigned ports now, but the check is
  the same — the number moves with config versions, the served name
doesn't). Each has an **adopt** branch (a healthy instance of *this* served
  name is attached to as the tracked process, not relaunched) and a **wait**
  branch (a *foreign* holder, or a port held by an in-flight boot that isn't
  healthy yet, is waited on, never killed out of band — the script never
double-launches an in-flight boot). They `exec` vllm; they kill nothing.
- **No out-of-band kills anywhere.** No script on this box stops a process
  the router tracks; there are no zombie nets. An out-of-state process (a
  manual boot) is a human reclaiming the card — the manual-boot note in the
  gateway section is the policy.
- **Rollback**: restore `llama-swap.yaml.last-good` over `llama-swap.yaml`
  (atomic mv; the 2-s poll reloads it). The pre-re-land wrapper generation is parked cold in
  `__new_mess/` if an old-layout state is ever needed — restoring it means
  restoring the whole old layout, not a one-file swap.
- **The journal is the ops log**: `journalctl --user -u ml-llama-swap -f`
  (everything, because `logToStdout: both`); grep `matrix:` for routing
  decisions, `Health check passed` for readiness, `reloading configuration`
  / `configuration reloaded` for reloads, and the engine's own lines for
  load/exit. The `:8081` UI and its `/logs` rings show the same at 100 KB
  depth.
- **A window is a script, not a habit**: self-deadline, a separate backstop
  watcher, and the marker written only after the box is back to its
  known-good state.

