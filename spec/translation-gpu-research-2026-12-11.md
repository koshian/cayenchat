# 翻訳エンジンの GPU 方針と測定基準（2026-12-11）

Issue #1391 の調査記録。ユーザー向けのバックエンド選択、実行時の選択、OS 別配布変更は後続 Issue #1392・#1393 の範囲とする。CPU の本体に別ビルドの GPU module を後から追加する構成の PoC は `spec/translation-dynamic-backends-poc-2026-12-11.md`（#1437）、OS/arch 別の可否・ABI 互換条件・配置の制約・サイズとビルド時間は `spec/translation-gpu-backend-matrix-2026-12-11.md`（#1438）にある。

## 採用方針

現行翻訳エンジンで採用するバックエンドは **CPU**。既定も CPU とし、GPU を利用できる端末でも自動で GPU に切り替えない。根拠は、現在の実装がすべてのデバイスを明示的に外しており（`crates/translate/src/engine.rs`）、GPU の速度・メモリ・対応モデルを同条件で比較した測定がないこと、GPU 対応を既定にすると端末ごとのドライバー、ランタイム、配布物の条件が増えること。GPU対応の有効性は保留し、実測後に別途採否を決める。

CPU は必須の基準構成とする。CPU/GPU の翻訳比較では、同一の CayenChat コミット、モデルファイル（同じ revision・量子化・SHA-256）、入力と言語方向、コンテキスト、出力上限、greedy sampling、スレッド数を使う。CPU は offload なし、GPU は offload 層数と実際に使われたデバイスを記録する。バックエンド・デバイス・offload 層数は比較条件ではなく記録する測定結果であり、CPU の offload なしと GPU の offload ありを比較できる。GPU 初期化失敗や CPU fallback の試行は GPU の集計に入れない。測定値なしに「GPU が速い」とは扱わない。

## llama.cpp の候補と配布上の条件

ワークスペースが固定する `llama-cpp-2` は utilityai/llama-cpp-rs の commit `0364f5da1c6a6ee37f507031f116ce4a09b28594`、同梱 llama.cpp のバージョンは D098 で選定したもの。固定 checkout の Cargo feature には `metal`、`cuda`、`vulkan`、`rocm`、`opencl` がある。CMake バックエンドをビルド時に選ぶ機能であり、現在の CayenChat はそれらを `cayenchat-translate/llama` から有効にしていない。`llama.cpp` 自体は複数バックエンドのビルドと実行時デバイス選択を持つが、このアプリの Rust engine はデバイス列挙・選択を実装していない。

| 候補 | ビルド条件と実行時依存 | 配布上の含意 |
|---|---|---|
| CPU | GPU SDK 不要。既存の全対応ビルドで使用 | 現行配布と互換。GPU がない端末にも同じ成果物を使える。 |
| Metal | Apple の Metal 対応環境でビルド。llama.cpp は macOS で既定有効、Rust binding は `metal` feature を用意 | Apple 向けのビルド設定・成果物を検証する。Metal を有効にした成果物が GPU のない macOS 環境でも起動できるか、現在の Rust 結合では実証していない。 |
| CUDA | NVIDIA CUDA Toolkit と対応コンパイラでビルド。実行時に NVIDIA driver/GPU が必要。binding は Linux で CUDA runtime/cuBLAS を静的リンクする構成、Windows では CUDA DLL 群を同梱または導入する構成を想定 | CUDA 版は OS・GPU ランタイムに依存する別成果物として扱う必要がある。ツールキットの再配布条件と NVIDIA runtime/driver の配布条件をリリース前に確認する。 |
| Vulkan | Vulkan SDK / SPIR-V headers 等でビルド。実行時に Vulkan loader と GPU vendor の ICD/driver が必要 | SDK はビルド時だけでも、各端末で loader と動作する GPU driver が要る。Windows・Linux の成果物と異なる driver 組み合わせを検証する必要がある。 |
| ROCm/HIP | HIP/ROCm SDK でビルド。対応する AMD GPU と ROCm userspace/driver が必要 | 対応 GPU・OS・ROCm 版の組み合わせを限定した別成果物となる。AMD ROCm 10.2.0 の互換表は Radeon 780M の Linux 構成として Ubuntu 24.04.5 (HWE kernel 7.0) と Ubuntu 26.04.1 (kernel 7.0) を掲載し、Windows は Windows 11 25H2 と Adrenalin 26.11.2 を掲載する。今回の Debian 環境は対象外。 |
| OpenCL | OpenCL SDK でビルド。実行時 OpenCL loader と vendor runtime が必要 | 固定 binding のコメント上は主に Adreno 向け。汎用 AMD iGPU 対応とはみなさない。 |

上表は固定 Rust binding の feature と build script、および llama.cpp の公式ビルド文書から得た候補整理であり、CayenChat の GPU ビルド成功や動作を意味しない。llama.cpp は backend の複数ビルドと device 選択について説明しているが、GPU 利用には対応 driver/device が必要である（[llama.cpp build guide](https://github.com/ggml-org/llama.cpp/blob/master/docs/build.md)、[llama-cpp-rs pinned manifest](https://github.com/utilityai/llama-cpp-rs/blob/0364f5da1c6a6ee37f507031f116ce4a09b28594/llama-cpp-2/Cargo.toml)、[pinned sys build script](https://github.com/utilityai/llama-cpp-rs/blob/0364f5da1c6a6ee37f507031f116ce4a09b28594/llama-cpp-sys-2/build.rs)、[AMD ROCm 10.2.0 互換表](https://rocm.docs.amd.com/en/docs-10.2.0/compatibility/compatibility-matrix.html)）。Windows CUDA 版では CUDA runtime/cuBLAS DLL が動的依存となり、NVIDIA の現行 EULA が再配布可能な SDK 部品と配布条件を定める。CUDA DLL を配る場合はパッケージ構成を決める前にその条件を個別に確認する（[NVIDIA CUDA EULA](https://docs.nvidia.com/cuda/eula/index.html?type=2)）。ソフトウェアライセンス表示・通知は現行の llama.cpp MIT notice を維持する。モデルは引き続き配布物に同梱せず、PLaMo Community License の確認と同意後に利用者が取得する（D098）。

## 再現可能な比較手順

1. CayenChat の commit、OS/版、CPU 型とコア数、RAM、GPU 型と VRAM/共有メモリ、driver/runtime/SDK 版、Rust・C++ compiler、build profile と有効 Cargo features を記録する。測定前の空き・利用可能メモリも記録する。
2. モデル ID に加え、GGUF の publisher revision、quantization 名、ファイル byte 数と SHA-256 を記録する。CPU/GPU で同一ファイルを使う。別モデルや再量子化版の値は同じ比較表に混ぜない。
3. 新しい worktree の root で、次の順に実行する。`target/tmp` は worktree 内の一時領域とする。最初の `cargo test` がモデルを取得し、固定 SHA-256 と照合してから置く（`crates/translate/src/download.rs`）。`cargo metadata` は Cargo.lock が固定する `llama-cpp-sys-2` の git checkout を用意し、その同梱 llama.cpp ソースを `LLAMA_CPP_SRC` に設定する。

   ```sh
   export CAYENCHAT_TRANSLATE_MODEL=2b
   export CAYENCHAT_TRANSLATE_DIR="$PWD/target/tmp/models"
   MODEL="$CAYENCHAT_TRANSLATE_DIR/plamo-3-translate-2b-Q4_K_M.gguf"
   # 1. モデル取得と hash 照合を含む CayenChat の CPU 測定
   cargo test --locked -j 3 -p cayenchat-translate --features llama --release \
     --test real_model -- --ignored --nocapture --test-threads=1
   sha256sum "$MODEL"
   # 2. 固定版 llama.cpp の llama-bench (CPU)
   LLAMA_CPP_SRC="$(dirname "$(cargo metadata --locked --format-version 1 \
     --features cayenchat-translate/llama \
     | jq -r '.packages[] | select(.name == "llama-cpp-sys-2") | .manifest_path')")/llama.cpp"
   cmake -S "$LLAMA_CPP_SRC" -B target/tmp/llama-bench-cpu \
     -DCMAKE_BUILD_TYPE=Release -DLLAMA_BUILD_TESTS=OFF \
     -DLLAMA_BUILD_EXAMPLES=OFF -DLLAMA_BUILD_TOOLS=ON \
     -DLLAMA_BUILD_SERVER=OFF
   cmake --build target/tmp/llama-bench-cpu --target llama-bench -j 6
   target/tmp/llama-bench-cpu/bin/llama-bench -m "$MODEL" \
     -p 64 -n 32 -t 6 -ngl 0 -r 5 -o json
   ```

   `real_model` の `translates_short_chat_lines` は、`Translator::new` の後、各固定文の `submit` 直前から結果 callback までを計る。最初の文の初回値はモデルの遅延ロードを含み、プロセス起動、`Translator` 生成、モデル取得は含まない。これを「初回応答」の基準値とし、モデルロード単体の時間とは扱わない。続いて各文を1回ウォームアップし、各5回計測して生値と中央値を出す。`memory_before_during_and_after` の `before` と `loaded` は翻訳実行前と翻訳完了後のプロセス `VmRSS`。Linux では別途 `/proc/<pid>/status` の `VmHWM` と、必要に応じて PSS を採取する。OS の page cache を温めた初回応答を測る場合は、モデルファイルを一度読み込んだ後に同じ `cargo test` を再実行し、cold run と分けて記録する。

   `llama-bench` は同じ GGUF で prompt processing (`-p 64`) と token generation (`-n 32`) を各5回測り、JSON の各 `samples_ts` を tokens/s の生値として出す。これは CayenChat の PLaMo 翻訳テンプレート・文別入力を通らないため、llama.cpp のエンジン基準であり、翻訳レイテンシの代用ではない。CayenChat のリクエスト別生成 tokens/s を比較するには、llama.cpp の timing をエンジンから取り出せる実装が必要であり、今回の現行コードでは取得不能である。
4. GPU 試行。現行 engine は GPU を使えないため（`crates/translate/src/engine.rs`）、`real_model` による CayenChat の GPU 測定はバックエンド選択を入れる #1392 以降に行う。それまでの GPU 比較は `llama-bench` に限る。同じ `LLAMA_CPP_SRC`・モデル・入力・スレッド数で、対象 backend の CMake option を足した別のビルドディレクトリを作る（固定 checkout の `docs/build.md` と `ggml/CMakeLists.txt` による）。

   | backend | 上記 CMake 設定に足す option | 必要な SDK |
   |---|---|---|
   | Vulkan | `-DGGML_VULKAN=ON` | Vulkan SDK（`glslc` を含む） |
   | ROCm/HIP | `-DGGML_HIP=ON -DGPU_TARGETS=gfx1103`（Radeon 780M）、`HIPCXX`・`HIP_PATH` は `docs/build.md` の HIP 節に従う | ROCm |
   | CUDA | `-DGGML_CUDA=ON` | CUDA Toolkit |
   | Metal | macOS では既定で有効（`GGML_METAL`）。追加 option なし | Xcode |

   ```sh
   cmake -S "$LLAMA_CPP_SRC" -B target/tmp/llama-bench-vulkan \
     -DCMAKE_BUILD_TYPE=Release -DLLAMA_BUILD_TESTS=OFF \
     -DLLAMA_BUILD_EXAMPLES=OFF -DLLAMA_BUILD_TOOLS=ON \
     -DLLAMA_BUILD_SERVER=OFF -DGGML_VULKAN=ON
   cmake --build target/tmp/llama-bench-vulkan --target llama-bench -j 6
   target/tmp/llama-bench-vulkan/bin/llama-bench --list-devices
   target/tmp/llama-bench-vulkan/bin/llama-bench -m "$MODEL" \
     -p 64 -n 32 -t 6 -ngl 99 -dev Vulkan0 -r 5 -o json
   ```

   `-dev` には `--list-devices` が表示した名前を渡し、`-ngl` と device を結果に記録する。GPU ビルドで CPU 値を測る場合は、`-ngl 0` だけでは KV cache や大きな batch op が GPU にオフロードされる可能性があるため、`-dev none` を指定する。例: `llama-bench -m "$MODEL" -p 64 -n 32 -t 6 -ngl 0 -dev none -r 5 -o json`。GPU 用の option と実行例は固定版 llama.cpp の文書から写したもので、この環境では SDK・driver がなくビルドも実行もしていない（未検証）。
5. 比較する翻訳入力群（短文・中程度・長文、日本語方向を固定）、source/target、context 2048、最大入力 2000 bytes、最大生成 768 tokens、greedy 設定、スレッド数、release build を CPU/GPU で揃える。CPU は `n_gpu_layers=0`、GPU は offload 層数・デバイスを記録する。初回応答は手順3の区間（`submit` 直前から初回 callback まで、遅延ロードを含む）で比較し、ウォーム済み page cache の試行とは分ける。
6. アイドル時 baseline とロード後 peak/RSS (Linux では `VmRSS` と `VmHWM`)、可能なら PSS と GPU/共有 GPU メモリを記録する。OS が異なるメモリ指標は同じ尺度として比較しない。各測定時の空きメモリも記録する。
7. 各条件の生値を保存し、中央値を比較する。モデルの hash、入力文、言語方向、コンテキスト、出力上限、sampling、スレッド数が一致しない測定は比較不可と明記する。backend・device・offload 層は結果欄に記録する。backend 初期化失敗、GPU 不在、CPU fallback が起きた場合は実際に使用した backend として記録し、GPU の集計から外す。

CPU 基準の再測定（CayenChat engine `bf31f8e7ec6e9b563d3d8140fda064639f4c3b7d`、Debian GNU/Linux 13、Linux 6.12.115+deb13.1-amd64、AMD Ryzen 7 PRO 8840U / Radeon 780M、12論理 CPU、RAM 15 GiB、Rust 1.99.1、GCC/G++ 14.2.0、CMake 3.31.6、release、`llama` feature、binding commit `0364f5da1c6a6ee37f507031f116ce4a09b28594`）: PLaMo 3 Translate 2B Q4_K_M、1,807,203,040 bytes、SHA-256 `1ffd9073afcc70e35ccc942428aa2b73d7aa2b9ea779bf504b775369e0276c13`。実モデルの `VmRSS` は実行前217 MiB、翻訳後2,946 MiB。初回応答（遅延ロードを含む）は入力順に4,010、660、1,581、556 ms。ウォームアップ後の5回値と中央値は、英語→日本語 `it's out, check the changelog`: 753/763/669/663/697 ms（中央値697）、日本語→英語 `今日のリリースどうなった?`: 636/656/628/625/712 ms（中央値636）、英語→日本語 `lgtm, ship it. btw https://example.com/x?y=1 broke for me`: 1,880/1,938/1,879/2,015/2,411 ms（中央値1,938）、英語→日本語の予約トークンを含む固定文: 729/735/784/782/806 ms（中央値782）。固定版 llama.cpp 0.8.0-dev (`8642541b2`) の `llama-bench -p 64 -n 32 -t 6 -ngl 0 -r 5 -o json` は prompt processing が109.195–121.327 tokens/s（平均115.301）、generation が20.426–22.932 tokens/s（平均21.734）だった。後者は合成入力のエンジン基準であり、CayenChat 翻訳出力の生成速度ではない。記録時、メモリは15 GiB total、8.9 GiB available / 441 MiB free だった。これはCPU比較の再現可能な基準値で、GPU比較には同じ手順を各GPU環境でも実行する必要がある。

## 今回の未検証環境

測定環境は Debian GNU/Linux 13 系、Linux x86_64、AMD Ryzen 7 PRO 8840U / Radeon 780M、RAM 15 GiB。GGUF は前述の手順で取得・hash 検証した。`vulkaninfo` / `rocminfo` / `nvidia-smi` は利用できなかった。Radeon 780M の Vulkan または ROCm 実行、Apple Silicon Metal、NVIDIA CUDA、Windows GPU 実行、Vulkan/CUDA/Metal 配布物の driver なし端末での起動は未検証。したがって、この Issue では GPU 採用や性能向上を主張せず、CPU を当面の採用・既定として固定する。
