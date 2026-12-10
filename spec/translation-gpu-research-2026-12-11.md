# 翻訳エンジンの GPU 方針と測定基準（2026-12-11）

Issue #1391 の調査記録。ユーザー向けのバックエンド選択、実行時の選択、OS 別配布変更は後続 Issue #1392・#1393 の範囲とする。

## 採用方針

現行翻訳エンジンで採用するバックエンドは **CPU**。既定も CPU とし、GPU を利用できる端末でも自動で GPU に切り替えない。根拠は、現在の実装がすべてのデバイスを明示的に外しており（`crates/translate/src/engine.rs`）、GPU の速度・メモリ・対応モデルを同条件で比較した測定がないこと、GPU 対応を既定にすると端末ごとのドライバー、ランタイム、配布物の条件が増えること。GPU対応の有効性は保留し、実測後に別途採否を決める。

CPU は必須の基準構成とする。GPU と比較するときは、同一の CayenChat コミット、モデルファイル（同じ revision・量子化・SHA-256）、入力、コンテキスト、出力上限、greedy sampling、スレッド数を使う。GPU 側の offload 層数と実際に使われたデバイスも記録し、CPU 側は offload なしとする。測定値なしに「GPU が速い」とは扱わない。

## llama.cpp の候補と配布上の条件

ワークスペースが固定する `llama-cpp-2` は utilityai/llama-cpp-rs の commit `0364f5da1c6a6ee37f507031f116ce4a09b28594`、同梱 llama.cpp のバージョンは D098 で選定したもの。固定 checkout の Cargo feature には `metal`、`cuda`、`vulkan`、`rocm`、`opencl` がある。CMake バックエンドをビルド時に選ぶ機能であり、現在の CayenChat はそれらを `cayenchat-translate/llama` から有効にしていない。`llama.cpp` 自体は複数バックエンドのビルドと実行時デバイス選択を持つが、このアプリの Rust engine はデバイス列挙・選択を実装していない。

| 候補 | ビルド条件と実行時依存 | 配布上の含意 |
|---|---|---|
| CPU | GPU SDK 不要。既存の全対応ビルドで使用 | 現行配布と互換。GPU がない端末にも同じ成果物を使える。 |
| Metal | Apple の Metal 対応環境でビルド。llama.cpp は macOS で既定有効、Rust binding は `metal` feature を用意 | Apple 向けのビルド設定・成果物を検証する。Metal を有効にした成果物が GPU のない macOS 環境でも起動できるか、現在の Rust 結合では実証していない。 |
| CUDA | NVIDIA CUDA Toolkit と対応コンパイラでビルド。実行時に NVIDIA driver/GPU が必要。binding は Linux で CUDA runtime/cuBLAS を静的リンクする構成、Windows では CUDA DLL 群を同梱または導入する構成を想定 | CUDA 版は OS・GPU ランタイムに依存する別成果物として扱う必要がある。ツールキットの再配布条件と NVIDIA runtime/driver の配布条件をリリース前に確認する。 |
| Vulkan | Vulkan SDK / SPIR-V headers 等でビルド。実行時に Vulkan loader と GPU vendor の ICD/driver が必要 | SDK はビルド時だけでも、各端末で loader と動作する GPU driver が要る。Windows・Linux の成果物と異なる driver 組み合わせを検証する必要がある。 |
| ROCm/HIP | HIP/ROCm SDK でビルド。対応する AMD GPU と ROCm userspace/driver が必要 | 対応 GPU・OS・ROCm 版の組み合わせを限定した別成果物となる。AMD の現行互換表には Radeon 780M があるが、Linux は Ubuntu 26.04.1 (kernel 7.0) 系、Windows は Windows 11 25H2 と Adrenalin 26.11.2 が要件で、今回の Debian 環境は対象外。 |
| OpenCL | OpenCL SDK でビルド。実行時 OpenCL loader と vendor runtime が必要 | 固定 binding のコメント上は主に Adreno 向け。汎用 AMD iGPU 対応とはみなさない。 |

上表は固定 Rust binding の feature と build script、および llama.cpp の公式ビルド文書から得た候補整理であり、CayenChat の GPU ビルド成功や動作を意味しない。llama.cpp は backend の複数ビルドと device 選択について説明しているが、GPU 利用には対応 driver/device が必要である（[llama.cpp build guide](https://github.com/ggml-org/llama.cpp/blob/master/docs/build.md)、[llama-cpp-rs pinned manifest](https://github.com/utilityai/llama-cpp-rs/blob/0364f5da1c6a6ee37f507031f116ce4a09b28594/llama-cpp-2/Cargo.toml)、[pinned sys build script](https://github.com/utilityai/llama-cpp-rs/blob/0364f5da1c6a6ee37f507031f116ce4a09b28594/llama-cpp-sys-2/build.rs)、[AMD ROCm 10.2 互換表](https://rocm.docs.amd.com/projects/install-on-linux/en/latest/reference/system-requirements.html)）。Windows CUDA 版では CUDA runtime/cuBLAS DLL が動的依存となり、NVIDIA の現行 EULA が再配布可能な SDK 部品と配布条件を定める。CUDA DLL を配る場合はパッケージ構成を決める前にその条件を個別に確認する（[NVIDIA CUDA EULA](https://docs.nvidia.com/cuda/eula/index.html?type=2)）。ソフトウェアライセンス表示・通知は現行の llama.cpp MIT notice を維持する。モデルは引き続き配布物に同梱せず、PLaMo Community License の確認と同意後に利用者が取得する（D098）。

## 再現可能な比較手順

1. CayenChat の commit、OS/版、CPU 型とコア数、RAM、GPU 型と VRAM/共有メモリ、driver/runtime/SDK 版、Rust・C++ compiler、build profile と有効 Cargo features を記録する。
2. モデル ID に加え、GGUF の publisher revision、quantization 名、ファイル byte 数と SHA-256 を記録する。CPU/GPU で同一ファイルを使う。別モデルや再量子化版の値は同じ比較表に混ぜない。
3. 同じ release build、同じ翻訳入力群（短文・中程度・長文、日本語方向を固定）、source/target、context 2048、最大入力 2000 bytes、最大生成 768 tokens、同じ greedy 設定を使う。CPU は `n_gpu_layers=0`、GPU は offload 層数・デバイスを明記する。スレッド数は同じ値を指定する。
4. 初回はハッシュ検証とファイル読み込みを含む cold load として測る。OS の page cache を温めた状態の初回ロードも別記する。モデルをロードした後にウォームアップを 1 回行い、固定入力を各 5 回測り、各値と中央値を残す。翻訳レイテンシは submit から完了 callback まで。生成 tokens/s は llama の prompt/eval timing の eval token 数と eval 時間から算出し、エンドツーエンド時間と混同しない。
5. アイドル時 baseline とロード後 peak/RSS (Linux では `VmRSS` と `VmHWM`)、可能なら PSS と GPU/共有 GPU メモリを記録する。OS が異なるメモリ指標は同じ尺度として比較しない。各測定時の空きメモリも記録する。
6. 各条件の生値を保存し、中央値を比較する。バックエンド、device、offload 層、モデルの hash、入力文が一致しない測定は比較不可と明記する。バックエンド初期化失敗、GPU 不在、CPU fallback が起きた場合は実際に使用した backend として記録する。

既存の実測は Linux x86-64 release build、2B Q4_K_M、CPU でロード後 RSS 2.9 GiB、短いチャット文 0.5–2.3 秒（D098/D103、`spec/decisions.md`）である。これは CPU 基準の参考値だが、機器型・入力ごとの生値・初回ロード分解・eval tokens/s を残していないため、GPU 比較の測定値には使わない。既存 `real_model` ignored test は同じ実モデルを読み込み、翻訳時間と RSS を出力する。GPU の同条件計測用ハーネスは、バックエンド選択と timing の露出が実装された後に整備する。

## 今回の未検証環境

この調査環境は Debian GNU/Linux 13 系、Linux x86_64、AMD Ryzen 7 PRO 8840U / Radeon 780M、RAM 15 GiB。対象 GGUF はローカルに存在せず、llama.cpp の `vulkaninfo` / `rocminfo` / `nvidia-smi` 実行環境も確認できなかった。Radeon 780M の Vulkan または ROCm 実行、Apple Silicon Metal、NVIDIA CUDA、Windows GPU 実行、Vulkan/CUDA/Metal 配布物の driver なし端末での起動は未検証。したがって、この Issue では GPU 採用や性能向上を主張せず、CPU を当面の採用・既定として固定する。
