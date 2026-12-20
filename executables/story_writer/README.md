# Story Writer

A Xila Wasm application that writes a short story from a prompt with a tiny
language model. Type the start of a story and press **Write**. The story
appears token by token. **Stop** ends it early. The model has 260,000
parameters and was trained on TinyStories, so it writes simple stories for
small children and nothing else.

![Story Writer after it wrote a story from Once upon a time](screenshots/main.png)

The model runs on the platform's neural network device. The tokenizer (byte
pair encoding) and the sampler (temperature 1.0, top-p 0.9) are Rust code in
the application.

## Build

```sh
mise run check:guest
mise run build:applications
cargo test -p xila-story-writer
```

The guest is `target/wasm32-wasip1/release-wasm/story_writer.wasm`. It imports
Xila's graphics API and the WASI `fd_control` extension, so it needs a Xila
host.

## Package

The package holds the guest and three data files:

| File | Bytes | SHA-256 |
| --- | --- | --- |
| `data/stories260K.tflite` | 506,768 | `64fba76e5ee7b9ed692a2314c3d7bf1c71a51ace243ea8a7544dee8c35baf0af` |
| `data/tok512.bin` | 6,227 | `037cb335abb25d1fa9e8ecae30ed2a3a8ace9302862ebcdc05d51a6bbb10c312` |
| `data/LICENSE-stories260K.txt` | 1,323 | License notice of the model and the tokenizer |

The shortcut gives the paths of the model and the tokenizer as arguments after
`--`. The application finds them by their extensions, `.tflite` and `.bin`.

## Runtime contract

Story Writer needs a loader node at `/devices/nn/cpu` that supports
`LoadRequest::STATES_BY_NAME`. In Platforms, this is the Cargo feature
`neural-network-language-model` (or `neural-network`) of the shared drivers.
The loader must accept a model of 506,768 bytes.

1. The application opens the loader node, writes the model in blocks of
   4 KiB and sends `LOAD` with `STATES_BY_NAME`. The loader then keeps each
   input and the output of the same name (the key and value caches) in one
   buffer that persists between inferences.
2. It checks the layout of the export recipe: input 0 `tokens` int32 `[1,1]`,
   input 1 `input_pos` int32 `[1]`, the last input `mask` float32
   `[1,1,1,L]`, and output 0 `logits` float32 `[1,1,512]`. `L` is the cache
   length, 128 positions for prompt and story together.
3. For each step it writes `tokens`, `input_pos` and `mask`, sends `COMPUTE`
   and reads the logits. It never writes the caches.

A new story starts again at position 0 without a reset: the mask hides the
cache rows of the earlier story. The story ends at the beginning of text
token (1) or when the cache is full.

Memory on the device, measured with `nanoglia check` on a 64-bit host:

| Item | Bytes |
| --- | --- |
| Model | 506,768 |
| Graph block | 77,408 |
| Execution context, caches held in place as states | 263,392 |
| Guest (`wasm-opt -Oz`) | 49,628 |

Loading the model needs about 1 MB (1,013,536 bytes): the loader holds the model twice
while it streams in. While the model is open, it needs about 850 KB (847,568 bytes): the
model, the graph block and the execution context. Both need a board with PSRAM.

## Model provenance and regeneration

The checkpoint is `stories260K.pt` from
[karpathy/tinyllamas](https://huggingface.co/karpathy/tinyllamas), revision
`0bd21da7698eaf29a0d7de3992de8a46ef624add`. `tok512.bin` is the tokenizer of
the same checkpoint (llama2.c format). nanoglia's recipe `tools/llm-export`
converts the checkpoint: one signature `decode`, int8 weights, float32
activations, the caches as inputs and outputs.

```sh
# From tools/llm-export in a nanoglia checkout. The export is deterministic:
# the output matches the SHA-256 above.
uv run --locked python export.py --checkpoint stories260K.pt --cache-length 128 \
  --output stories260K.tflite
```

The host tests check the tokenizer against the model. The 32 greedy tokens
after the beginning of text token come from LiteRT's reference kernels
(nanoglia's `golden.py`). Platforms' backend computes the same tokens, and
they decode to "Once upon a time, there was a little girl named Lily."

## License

The application code is under the Apache License 2.0. The model and the
tokenizer are under the MIT License, `Copyright (c) 2023 Andrej`, as
`data/LICENSE-stories260K.txt` states. The TinyStories dataset that trained
the model is under CDLA-Sharing-1.0; that license applies to the dataset, not
to the trained weights.
