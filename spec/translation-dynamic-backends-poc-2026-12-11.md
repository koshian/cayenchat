# 動的 GGML バックエンドの PoC（2026-12-11）

Issue #1437（親 #1428 の 1/3）の記録。固定中の llama-cpp-rs commit `0364f5da1c6a6ee37f507031f116ce4a09b28594`（同梱 llama.cpp `8642541b2`、ggml 0.28.0）で、GPU SDK に依存しない CPU の Rust 本体に、別の CMake ビルドで作った GGML GPU module を後から追加してロードできるかを確かめた。OS/arch ごとの候補・ABI 互換条件・探索先・サイズとビルド時間の整理は #1438、CI と配布の設計は #1439 の範囲であり、ここでは扱わない（#1438 の結果は `spec/translation-gpu-backend-matrix-2026-12-11.md`）。本番の配布物・CI・`crates/` のコードは変更していない。

## 結論

- **成立する。** `llama-cpp-2` の `dynamic-backends` feature だけを有効にした本体（GPU SDK なしでビルド）に、別の CMake ビルドで作った `libggml-vulkan.so` を置いてロードすると、Vulkan デバイスが列挙され、CayenChat の翻訳エンジン（`cayenchat-translate` の `Translator`）が全層を GPU に offload して翻訳した。
- 本体（実行ファイルと `libllama` / `libggml` / `libggml-base`）の動的依存に GPU SDK・ランタイムは入らない。GPU ランタイム（`libvulkan.so.1`）への依存は GPU module だけにある。
- GPU module がない、GPU ランタイムがない、GPU がない（デバイス 0 個）、module が ELF でない場合は、どれも CPU で起動・翻訳できた。GPU を選んだ場合も CPU に fallback した（D118 の既存処理）。
- ただし採用前に CayenChat 側で塞ぐべき問題が 3 つある（「採用時に必要な対策」）。(1) 信頼できるディレクトリから 1 つもロードできないと、llama.cpp が初期化時に **カレントディレクトリと実行ファイルのディレクトリを探索**して見つかった module をロードする。(2) 途中で切れた module を置くと `dlopen` 中に **SIGBUS でプロセスごと落ちる**。(3) `dynamic-backends` では CPU 自体も module になり、CPU module が 1 つもないと翻訳できない。
- `dynamic-backends` と `vulkan` / `cuda` / `rocm` feature を同時に有効にする方法は目的に合わない。`vulkan` feature は shared ビルドでも本体に `-lvulkan` を出す（build.rs のコード読みによる。ビルドでは確かめていない）。GPU module は本体とは別の CMake ビルドで作る。

## 前提: 固定版の仕組み（コード読み）

固定 checkout の `llama-cpp-sys-2/build.rs`、`llama-cpp-2/src/llama_backend.rs`、同梱 `ggml/src/ggml-backend-reg.cpp`、`src/llama.cpp` を読んだ結果。

- `dynamic-backends` は `dynamic-link` を含む。`dynamic-link` で `BUILD_SHARED_LIBS=ON` となり、`libllama.so` / `libggml.so` / `libggml-base.so` を動的リンクする。`dynamic-backends` は加えて `GGML_BACKEND_DL=ON`、`GGML_CPU_ALL_VARIANTS=ON`、`GGML_BACKEND_DIR=<OUT_DIR>/backends` を CMake に渡す。CPU backend も `libggml-cpu-<variant>.so` の module になり、`<OUT_DIR>/backends` に入る（x86_64 では 14 variant）。
- `GGML_BACKEND_DIR` には cargo の `OUT_DIR` の絶対パスが入り、`libggml.so` に文字列として埋め込まれる。配布先には存在しないパスであり、開発機では存在する。
- build.rs は `GGML_` で始まる環境変数を CMake の cache entry として渡す（build.rs が明示的に設定する option を除く）。
- `llama_cpp_2::llama_backend::load_backends_from_path(dir)` は `ggml_backend_load_all_from_path(dir)` を呼ぶ。戻り値はなく、何個ロードできたかは返らない。パスが UTF-8 でないか NUL を含むと panic する（`expect`）。`LlamaBackend::init` より前に呼ぶ。
- `ggml_backend_load_all_from_path(dir)` は backend 名（`cuda`、`hip`、`metal`、`vulkan`、…、`cpu`）ごとに `dir` 内の `libggml-<name>-*.so` を全部 `dlopen` し、`ggml_backend_score()` が最大のものを登録する。variant のない `libggml-<name>.so` は score が 0 のときに試す。module の `ggml_backend_init()` が返す `api_version` が本体の `GGML_BACKEND_API_VERSION` と違えば拒否する。最後に環境変数 `GGML_BACKEND_PATH` があれば、そのファイルも無条件にロードする。
- release ビルド（`NDEBUG`）では `silent` になり、`dlopen` の失敗や score 関数の欠如はログに出ない。
- `llama_backend_init()`（`LlamaBackend::init`）は、登録済み backend が 0 個なら `ggml_backend_load_all()`、つまり `dir_path = NULL` で探索する。このとき探索先は `GGML_BACKEND_DIR`（埋め込まれた `OUT_DIR`）、**実行ファイルのディレクトリ、カレントディレクトリ**の順になる。`llama_supports_gpu_offload()` などの関数も、0 個なら同じ探索をする。
- build.rs のリンク指定: `vulkan` feature は `dynamic-link` の有無に関係なく `cargo:rustc-link-lib=vulkan`（Windows は `vulkan-1`）を出す。`cuda` と `rocm` の runtime リンク（`cudart`/`cublas`/`cuda`、`amdhip64`/`rocblas`/`hipblas`）は `!build_shared_libs` のときだけ出す。ただしこれらの feature を有効にすると、本体のビルドで GPU SDK が必要になる。Apple では Metal/MetalKit framework を常にリンクし、`llama-cpp-2` は macOS aarch64 で `metal` feature を強制する（システム framework であり、追加 SDK は要らない）。
- `cayenchat-translate` の engine（`crates/translate/src/engine.rs`）は `list_llama_ggml_backend_devices()` の `Gpu` / `IntegratedGpu` を GPU として扱い、CPU 指定では `with_devices(&[])` と `n_gpu_layers=0` でロードする。この PoC はこのコードを変えずに使う。

## 再現手順

環境: Debian GNU/Linux 13、Linux 6.12.115+deb13.1-amd64、x86_64、AMD Ryzen 7 PRO 8840U / Radeon 780M、12 論理 CPU、RAM 15 GiB、Rust 1.99.1、GCC/G++ 14.2.0、CMake 3.31.6。CayenChat commit `6f84d675265b2e667f5ed5e6e2dbbc21f75666b0`。作業は worktree の root で行い、一時ファイルは `target/tmp` に置く。

### 1. 本体（CPU のみ、dynamic-backends）

ワークスペース外の小さな crate から `cayenchat-translate`（`llama` feature）を使い、同じ git rev の `llama-cpp-2` に `dynamic-backends` を足す。feature の統合で、`cayenchat-translate` の engine も dynamic-backends 版の `llama-cpp-2` にリンクされる。`Cargo.lock` はリポジトリのものをコピーし、依存の版を揃える。

`target/tmp/dyn-poc/Cargo.toml`:

```toml
[package]
name = "dyn-backend-poc"
version = "0.0.0"
edition = "2024"
publish = false

[workspace]

[dependencies]
cayenchat-translate = { path = "../../../crates/translate", features = ["llama"] }
llama-cpp-2 = { git = "https://github.com/utilityai/llama-cpp-rs", rev = "0364f5da1c6a6ee37f507031f116ce4a09b28594", default-features = false, features = ["dynamic-backends"] }
```

`target/tmp/dyn-poc/src/main.rs`:

```rust
//! Usage: dyn-backend-poc <devices|translate|offload> [MODEL.gguf]
//! POC_BACKEND_DIR: directory to load modules from before init (unset: skip).
//! POC_DEVICE: cpu|gpu for `translate`. CAYENCHAT_TRANSLATE_DIR: model store.
use std::sync::mpsc;
use std::time::{Duration, Instant};

use cayenchat_translate::download::download;
use cayenchat_translate::model::ModelStore;
use cayenchat_translate::{CancelToken, Device, Language, ModelId, Request, Translator};
use llama_cpp_2::list_llama_ggml_backend_devices;

fn list(label: &str) {
    let devices = list_llama_ggml_backend_devices();
    println!("{label}: {} device(s)", devices.len());
    for d in devices {
        println!(
            "  #{} {} [{}] {:?} '{}' total={} MiB",
            d.index, d.name, d.backend, d.device_type, d.description, d.memory_total >> 20
        );
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mode = args.get(1).map(String::as_str).unwrap_or("devices");
    if let Some(dir) = std::env::var_os("POC_BACKEND_DIR") {
        let started = Instant::now();
        llama_cpp_2::llama_backend::load_backends_from_path(std::path::Path::new(&dir));
        println!("load_backends_from_path({}) took {:?}", dir.to_string_lossy(), started.elapsed());
    }
    list("before init");
    match mode {
        "devices" => {
            let backend = llama_cpp_2::llama_backend::LlamaBackend::init().unwrap();
            list("after init");
            println!("supports_gpu_offload={}", backend.supports_gpu_offload());
        }
        "translate" => {
            let dir = std::env::var_os("CAYENCHAT_TRANSLATE_DIR").expect("CAYENCHAT_TRANSLATE_DIR");
            let store = ModelStore::for_model(&dir, ModelId::default());
            if !store.is_installed() {
                let cancel = CancelToken::new();
                download(&store, &cancel, &mut |_| {})
                    .and_then(|verified| verified.install(&cancel))
                    .unwrap();
            }
            let translator = Translator::new(store.directory());
            if std::env::var("POC_DEVICE").as_deref() == Ok("gpu") {
                translator.set_device(Device::Gpu);
            }
            let (tx, rx) = mpsc::channel();
            let started = Instant::now();
            translator
                .submit(
                    Request {
                        text: "it's out, check the changelog".into(),
                        source: None,
                        target: Some(Language::Japanese),
                        model: Some(ModelId::default()),
                    },
                    CancelToken::new(),
                    move |result| {
                        let _ = tx.send(result);
                    },
                )
                .unwrap();
            let result = rx.recv_timeout(Duration::from_secs(300));
            println!("result after {:?}: {result:?}", started.elapsed());
            println!("chosen {:?}, runs on {:?}", translator.device(), translator.active_device());
            list("after translate");
        }
        "offload" => {
            // llama.cpp's own log (stderr) reports the offloaded layers.
            use llama_cpp_2::model::{LlamaModel, params::LlamaModelParams};
            let backend = llama_cpp_2::llama_backend::LlamaBackend::init().unwrap();
            let params = LlamaModelParams::default().with_n_gpu_layers(u32::MAX);
            let model = LlamaModel::load_from_file(&backend, &args[2], &params);
            println!("load: {}", if model.is_ok() { "ok" } else { "failed" });
        }
        other => panic!("unknown mode {other}"),
    }
}
```

```sh
mkdir -p target/tmp/dyn-poc/src   # 上の 2 ファイルを置く
cp Cargo.lock target/tmp/dyn-poc/
(cd target/tmp/dyn-poc && cargo build --release -j 6)
```

配布時の配置を模して、実行ファイル・共有ライブラリ・module を別々のディレクトリに置く。本体には RUNPATH がないため、この PoC では `LD_LIBRARY_PATH` で共有ライブラリを探させる。

```sh
R=$PWD/target/tmp/poc-run
OUT=$(ls -d $PWD/target/tmp/dyn-poc/target/release/build/llama-cpp-sys-2-*/out)
mkdir -p $R/bin $R/lib $R/backends $R/empty $R/models
cp target/tmp/dyn-poc/target/release/dyn-backend-poc $R/bin/
cp -P $OUT/lib/lib*.so* $R/lib/
cp $OUT/backends/*.so $R/backends/
```

### 2. GPU module（別の CMake ビルド、Vulkan）

同じ固定 checkout の同梱 llama.cpp を、本体とは別のビルドディレクトリで CMake ビルドし、`ggml-vulkan` target だけを作る。この環境には Vulkan SDK がないため、Debian 13 の `libvulkan-dev`、`glslc`、`spirv-headers`、`libshaderc1` を `apt-get download` で取得し、`dpkg -x` で `target/tmp/vkdeps/root` に展開して使った（root 権限なし）。展開した `libvulkan.so` はシステムの `libvulkan.so.1` を指す symlink で、展開先では切れるため、`Vulkan_LIBRARY` にはシステムの `libvulkan.so.1` を直接渡す。

```sh
mkdir -p target/tmp/vkdeps/debs target/tmp/vkdeps/root
(cd target/tmp/vkdeps/debs && apt-get download libvulkan-dev glslc spirv-headers libshaderc1)
for d in target/tmp/vkdeps/debs/*.deb; do dpkg -x "$d" target/tmp/vkdeps/root; done
V=$PWD/target/tmp/vkdeps/root/usr
export LD_LIBRARY_PATH=$V/lib/x86_64-linux-gnu   # glslc が libshaderc.so.1 を探す
LLAMA_CPP_SRC="$(dirname "$(cargo metadata --locked --format-version 1 \
  --features cayenchat-translate/llama \
  | jq -r '.packages[] | select(.name == "llama-cpp-sys-2") | .manifest_path')")/llama.cpp"
cmake -S "$LLAMA_CPP_SRC" -B target/tmp/ggml-vulkan-module \
  -DCMAKE_BUILD_TYPE=Release -DBUILD_SHARED_LIBS=ON -DGGML_BACKEND_DL=ON \
  -DGGML_NATIVE=OFF -DGGML_VULKAN=ON -DGGML_CPU=OFF \
  -DLLAMA_BUILD_TESTS=OFF -DLLAMA_BUILD_EXAMPLES=OFF -DLLAMA_BUILD_TOOLS=OFF \
  -DLLAMA_BUILD_SERVER=OFF -DLLAMA_BUILD_COMMON=OFF -DLLAMA_CURL=OFF -DLLAMA_OPENSSL=OFF \
  -DVulkan_INCLUDE_DIR=$V/include \
  -DVulkan_LIBRARY=/usr/lib/x86_64-linux-gnu/libvulkan.so.1 \
  -DVulkan_GLSLC_EXECUTABLE=$V/bin/glslc -DCMAKE_PREFIX_PATH=$V
cmake --build target/tmp/ggml-vulkan-module --target ggml-vulkan -j 10
unset LD_LIBRARY_PATH
mkdir -p $R/backends-gpu
cp $R/backends/*.so target/tmp/ggml-vulkan-module/bin/libggml-vulkan.so $R/backends-gpu/
```

### 3. 実行

各ケースは `$R/empty`（module を含まない空ディレクトリ）をカレントディレクトリにして実行した。

```sh
cd $R/empty
export LD_LIBRARY_PATH=$R/lib CAYENCHAT_TRANSLATE_DIR=$R/models
# CPU module のみ
POC_BACKEND_DIR=$R/backends $R/bin/dyn-backend-poc devices
POC_BACKEND_DIR=$R/backends $R/bin/dyn-backend-poc translate            # 0.8B モデルを取得して翻訳
POC_BACKEND_DIR=$R/backends POC_DEVICE=gpu $R/bin/dyn-backend-poc translate
# Vulkan module 追加（この環境では GPU デバイスなし）
POC_BACKEND_DIR=$R/backends-gpu POC_DEVICE=gpu $R/bin/dyn-backend-poc translate
# Mesa の lavapipe（ソフトウェア Vulkan）を GPU デバイスとして見せる
VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.json GGML_VK_VISIBLE_DEVICES=0 \
  POC_BACKEND_DIR=$R/backends-gpu POC_DEVICE=gpu $R/bin/dyn-backend-poc translate
VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.json GGML_VK_VISIBLE_DEVICES=0 \
  POC_BACKEND_DIR=$R/backends-gpu $R/bin/dyn-backend-poc offload \
  $R/models/plamo-3-translate-0.8b-Q4_K_M.gguf 2>&1 | grep -E 'using device|offload|model buffer'
# Vulkan ランタイムなし（private mount namespace で libvulkan.so.1 を空ファイルに差し替える）
POC_BACKEND_DIR=$R/backends-gpu POC_DEVICE=gpu unshare -rm sh -c \
  'mount --bind /dev/null /usr/lib/x86_64-linux-gnu/libvulkan.so.1.4.309 && exec $0 translate' \
  $R/bin/dyn-backend-poc
# 壊れた module
mkdir -p $R/backends-broken && cp $R/backends/*.so $R/backends-broken/
echo garbage > $R/backends-broken/libggml-vulkan.so
POC_BACKEND_DIR=$R/backends-broken $R/bin/dyn-backend-poc devices
head -c 4096 target/tmp/ggml-vulkan-module/bin/libggml-vulkan.so > $R/backends-broken/libggml-vulkan.so
POC_BACKEND_DIR=$R/backends-broken $R/bin/dyn-backend-poc devices
```

「module なし」は、開発ビルドでは `libggml.so` に埋め込まれた `<OUT_DIR>/backends` が初期化時の探索先になり CPU module が見つかってしまうため、そのディレクトリの名前を一時的に変えて確かめた（`mv $OUT/backends $OUT/backends.off` の後に `POC_BACKEND_DIR=$R/empty` で実行し、終わったら戻す）。

## 結果

### 依存解析（`readelf -d`）

| ファイル | NEEDED | RUNPATH |
|---|---|---|
| `dyn-backend-poc`（本体、4,301,064 bytes） | `libggml-base.so.0`、`libggml.so.0`、`libllama.so.0`、`libgcc_s.so.1`、`libc.so.6`、`ld-linux-x86-64.so.2` | なし |
| `libllama.so.0.8.0` | `libggml.so.0`、`libggml-base.so.0`、`libstdc++.so.6`、`libm.so.6`、`libgcc_s.so.1`、`libc.so.6` | なし |
| `libggml.so.0.28.0` | `libggml-base.so.0`、`libstdc++.so.6`、`libgcc_s.so.1`、`libc.so.6` | なし |
| `libggml-base.so.0.28.0` | `libstdc++.so.6`、`libm.so.6`、`libgcc_s.so.1`、`libc.so.6` | なし |
| `libggml-cpu-zen4.so`（他の CPU variant も同じ） | `libggml-base.so.0`、`libstdc++.so.6`、`libm.so.6`、`libgcc_s.so.1`、`libc.so.6` | なし |
| `libggml-vulkan.so`（別 CMake ビルド、40,922,960 bytes） | `libggml-base.so.0`、**`libvulkan.so.1`**、`libstdc++.so.6`、`libm.so.6`、`libgcc_s.so.1`、`libc.so.6` | ビルドディレクトリの絶対パス |

本体側に Vulkan・CUDA・HIP の依存はない。`default-features = false` のため OpenMP（`libgomp`）にも依存しない。GPU ランタイムへの依存は GPU module だけにある。`LD_DEBUG=libs` で見ると、Vulkan module の `libggml-base.so.0` は module 自身の RUNPATH のものではなく、本体が先にロードした `libggml-base.so.0`（SONAME 一致）に解決された。プロセス内の ggml は 1 つだけになる。別ビルドの `libggml-base.so.0.28.0` は本体のものとバイト列が違うが、この組み合わせで動いた。ABI 互換の条件（どこまで違ってよいか）は #1438 で整理する。

### 動作

| ケース | 結果 |
|---|---|
| CPU module のみ、`devices` | `libggml-cpu-zen4.so` を選んでロード（`load_backends_from_path` 5.8 ms）。デバイスは `CPU` 1 個、`supports_gpu_offload=false` |
| CPU module のみ、`translate`（CPU） | 翻訳成功「もう出たよ、チェンジログを確認して。」。`chosen Cpu, runs on Some((Plamo0_8b, Cpu))` |
| CPU module のみ、`translate`（GPU 指定） | GPU デバイスなしで CPU に fallback して翻訳成功。`chosen Gpu, runs on Some((Plamo0_8b, Cpu))` |
| CPU + Vulkan module、GPU なし（この環境の既定） | Vulkan module はロードされるが `ggml_vulkan: No devices found.`、デバイスは `CPU` のみ。GPU 指定でも CPU で翻訳成功（`runs on ... Cpu`） |
| CPU + Vulkan module、lavapipe を見せる | `Vulkan0 [Vulkan] Gpu 'llvmpipe (LLVM 19.1.7, 256 bits)'` と `CPU` の 2 個。GPU 指定で翻訳成功、`chosen Gpu, runs on Some((Plamo0_8b, Gpu))`。llama.cpp のログは `using device Vulkan0`、`offloaded 17/17 layers to GPU`、`Vulkan0 model buffer size = 326.29 MiB` |
| Vulkan ランタイムなし（`libvulkan.so.1` を空ファイル化） | Vulkan module の `dlopen` が失敗し、何も出力せずに飛ばす。CPU で翻訳成功 |
| ELF でない module（`echo garbage`） | 何も出力せずに飛ばし、CPU でデバイス列挙成功 |
| 途中で切れた module（先頭 4096 bytes） | **`dlopen` 中に SIGBUS でプロセス終了（exit 135）** |
| module なし（信頼ディレクトリ・`OUT_DIR`・実行ファイルのディレクトリ・カレントディレクトリのどれにもない） | 初期化は成功するがデバイス 0 個。翻訳要求は `Err(Engine("null result from llama cpp"))` を返し、プロセスは落ちない |
| 信頼ディレクトリは空、カレントディレクトリに CPU module | **`LlamaBackend::init` がカレントディレクトリの `libggml-cpu-zen4.so` をロード** |
| 信頼ディレクトリは空、実行ファイルのディレクトリに CPU module | **`LlamaBackend::init` が実行ファイルのディレクトリの module をロード** |

この環境の Radeon 780M は、作業ユーザーが `render` グループに属さず `/dev/dri/renderD128` の ACL も gdm だけに与えられているため、Vulkan から見えない。上の「GPU なし」はこの状態での結果である。lavapipe は CPU 上で動くソフトウェア Vulkan であり、GPU の性能や実機の動作を示すものではない。lavapipe での翻訳は 50.5 秒かかった（CPU では 1.7–4.0 秒。並行ビルドの有無で違い、性能値としては扱わない）。lavapipe の結果が示すのは、別ビルドの GPU module を経由した offload・計算・翻訳の経路が最後まで動くことだけである。

### GPU を使ったかの判別

- `list_llama_ggml_backend_devices()` の `backend`（`Vulkan`）と `device_type`（`Gpu` / `IntegratedGpu`）で GPU デバイスの有無が分かる。GPU module がロードされてもデバイスが 0 個なら、ここに現れない。
- `Translator::active_device()` が実際にモデルを載せた device を返す（D118）。fallback した場合は `Cpu` になる。
- llama.cpp のログ（`using device Vulkan0`、`offloaded N/M layers to GPU`、`<device> model buffer size`）が offload 層数と device を示す。現在の engine はログを止めている（`send_logs_to_tracing(... with_logs_enabled(false))`）ため、offload 層数を記録するにはログを通すか、モデルロード後に層の配置を問い合わせる実装が要る。
- 注意: `GGML_VK_VISIBLE_DEVICES` を設定すると、ggml は種類が CPU の Vulkan デバイス（lavapipe）も `Gpu` として報告する。この環境変数が設定されていると、engine の `gpus()` はソフトウェア実装を GPU と見なす。既定（未設定）では CPU 種別の Vulkan デバイスは除外された。

### 時間とサイズ（参考値）

正式な測定は #1438 の範囲。この PoC で得た値を参考として残す。

- PoC 本体の release クリーンビルド（`cargo build --release -j 6`、依存 crate と CPU 14 variant を含む）: 415 秒。
- Vulkan module の CMake ビルド（`-j 10`、configure 後、`ggml-vulkan` と `ggml-base` のみ。CPU ケースの翻訳実行と並行）: 約 96 秒（最初の実行がリンクで失敗するまでの時間。`Vulkan_LIBRARY` を直した再実行はリンクだけで終わった）。
- CPU module 14 個の合計: 20,459,744 bytes（`tar | zstd -19` で 2,303,819 bytes）。本体の共有ライブラリ（`libggml-base`、`libggml`、`libllama`）: 6,175,704 bytes。`libggml-vulkan.so`: 40,922,960 bytes（`zstd -19` で 5,039,505 bytes。strip していない）。

## 採用時に必要な対策

CayenChat が `dynamic-backends` を採用する場合、`cayenchat-translate` の engine（または feature を分けた初期化処理）に次が要る。実装は #1393 以降で行う。

1. **探索先の固定とカレントディレクトリ探索の防止。** module は、アプリが決めた信頼できるディレクトリ（配布物内の所定のディレクトリ）からだけロードする。`load_backends_from_path` の後に `ggml_backend_reg_count()`（`llama-cpp-sys-2` が公開）が 0 なら、`LlamaBackend::init` を呼ばずに engine を使用不可（`Error::Unavailable` 相当）にする。0 のまま init すると、llama.cpp が埋め込みパス・実行ファイルのディレクトリ・カレントディレクトリを探索する（上の結果）。`llama_supports_gpu_offload()` など、0 個のときに同じ探索をする関数も同じ条件で呼ばない。
2. **CPU module を必ず同梱する。** `dynamic-backends` では CPU も module であり、CPU module がなければ翻訳できない。CPU module は本体と同じビルドの成果物とし、GPU module と違って省略可能にしない。
3. **module の配置を原子的に行う。** 途中で切れた ELF は `dlopen` で SIGBUS を起こし、アプリごと落ちる。GPU module を後から追加する方式では、checksum を照合したファイルを別名で書いてから rename で置く。信頼ディレクトリに書きかけのファイルを置かない。
4. **環境変数。** `GGML_BACKEND_PATH` は追加の module を 1 つ無条件にロードさせる。`GGML_VK_VISIBLE_DEVICES` はソフトウェア Vulkan を GPU に見せる。どちらもユーザー自身の環境で設定されるものだが、扱い（そのまま許すか、engine 起動前に外すか）を #1439 の設計で決める。
5. **ログ。** release の ggml は module のロード失敗を出力しない。どの module が登録されたかは、ロード後の `ggml_backend_reg_*` やデバイス列挙からアプリ側で記録する。
6. **共有ライブラリの探索。** 本体には RUNPATH がない。Linux では `$ORIGIN` 相対の RUNPATH を本体に付けるか、同じディレクトリに置く方式を #1438/#1439 で決める。GPU module の RUNPATH には CMake のビルドディレクトリの絶対パスが入るため、配布する module は `CMAKE_SKIP_BUILD_RPATH=ON`（または install 手順）で作る。

## binding 修正・固定版更新の選択肢

| 選択肢 | 内容 | 評価 |
|---|---|---|
| A. 固定版のまま、CayenChat 側で回避 | `dynamic-backends` feature を有効にし、`llama-cpp-sys-2` を直接の依存に加えて `ggml_backend_reg_count()` を確かめる（上の対策 1）。ディレクトリ走査に任せず、CayenChat が選んだファイルを `ggml_backend_load(path)` で個別にロードする方法もある | 固定版の更新なしで成立する。PoC はこの形。ただし `load_backends_from_path` は非 UTF-8 パスで panic するため、パスの扱いは sys 関数を直接呼ぶか、事前に検査する |
| B. 固定版のまま、`GGML_` 環境変数で GPU module も cargo ビルド内で作る | build.rs は `GGML_VULKAN=ON` などを CMake に渡すため、`vulkan` feature なしで `<OUT_DIR>/backends` に GPU module ができ、本体に `-lvulkan` は付かない見込み | 未検証（ビルドしていない）。本体のビルドごとに GPU SDK と GPU module のビルドが要り、GPU 成果物を本体と別に作り置く目的に合わない |
| C. llama-cpp-rs に修正を提案し、固定版を更新 | `load_backends_from_path` が登録数（または `Result`）を返し `OsStr` パスを受ける、`GGML_BACKEND_DIR` の埋め込みを止める option、`vulkan` feature の直接リンクを `dynamic-backends` 時に出さない、など | 上流の採否と時期に依存する。A で足りるため、PoC の範囲では必須ではない |
| D. `vulkan` / `cuda` / `rocm` feature を本体で有効にする | 本体のビルドで GPU SDK が必要になり、`vulkan` は本体を `libvulkan` に直接リンクする | 不採用。本体のライフサイクルを GPU から切り離す目的に反する |

推奨は A。GPU module は本体と同じ固定ソースから別の CMake ビルドで作る（この PoC の手順 2）。C は A の回避コードを減らすための改善として、必要になった時点で検討する。

## 未検証事項

- 実 GPU での動作: Radeon 780M（Vulkan/radv、ROCm）、NVIDIA（CUDA、Vulkan）、Apple Silicon（Metal）、Intel GPU。この環境では GPU デバイスにアクセスできず、lavapipe での経路確認に留まる。実機では、手順 2 の module と手順 3 の `translate`（`POC_DEVICE=gpu`、`VK_ICD_FILENAMES` と `GGML_VK_VISIBLE_DEVICES` は付けない）と `offload` を実行し、`Vulkan0` が `Gpu` / `IntegratedGpu` として列挙されること、`runs on ... Gpu`、`offloaded N/M layers to GPU` を記録する。
- CUDA・ROCm/HIP・Metal の module の別ビルドとロード（SDK がない）。
- Windows（DLL の探索順、`load_backends_from_path` の探索）と macOS（`dylib`、app bundle、署名、`metal` feature の強制との関係）、FreeBSD。#1438 の範囲。
- `api_version` が違う module の拒否（コード読みのみ）。異なる llama.cpp commit・コンパイラ・CMake option で作った module との組み合わせ（#1438）。
- 選択肢 B（`GGML_VULKAN=ON` の環境変数経由）のビルドとリンク結果。
- `vulkan` feature で本体が `libvulkan` に直接リンクされること（build.rs のコード読みのみ。ビルドしていない）。
- アプリ本体（`cayenchat` の GUI）への組み込みと、正式な配布構成でのサイズ・ビルド時間（#1438/#1439）。
