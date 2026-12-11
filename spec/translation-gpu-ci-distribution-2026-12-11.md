# 翻訳 backend の CI と配布設計（2026-12-11）

Issue #1439（親 #1428 の 3/3）の設計記録。根拠となる PoC と互換性・コスト調査は [`translation-dynamic-backends-poc-2026-12-11.md`](translation-dynamic-backends-poc-2026-12-11.md)（#1437）と [`translation-gpu-backend-matrix-2026-12-11.md`](translation-gpu-backend-matrix-2026-12-11.md)（#1438）を参照。本番 workflow、設定、配布物、コードはこの Issue では変更しない。

## 方針

- 通常の beta、Test Build、release workflow は GPU SDK を導入せず、GPU module をビルドしない。既定で全利用者に配るのは CPU backend を含む本体である。macOS の Metal は OS 標準 framework を使い、本体と同じ build の成果物として bundle に含める候補とする。Metal の実機動作は未検証であり、保証は別途実機確認後に行う。
- Linux x86_64 の PoC では `dynamic-backends` の本体と、別 CMake build の Vulkan module を組み合わせて動作した。CPU 本体から GPU SDK 依存を切り離すことは可能である。ただし固定版では CPU 自体も module になり、CPU module は必須。通常成果物には本体と同じ llama.cpp build から作った CPU module を含める。
- CUDA と ROCm/HIP は、SDK・toolchain が必要な独立 workflow と独立パッケージの候補とする。Vulkan も同じ仕組みで独立配布できるが、各 OS/arch の実機検証が済むまでは実験用成果物に限る。既定の本体が GPU module を探して見つからなくても CPU 翻訳できることを保つ。
- CUDA/HIP/Vulkan runtime と GPU driver は原則としてシステムに任せ、パッケージに含めない。Windows では CUDA/HIP runtime DLL の探索先が別途必要で、module の隣に置くだけでは見つからない。配布設計では利用者が公式 SDK/runtime を導入する前提を明示する。ドライバーは配布しない。Metal は OS framework を使う。
- この設計は GPU 対応や性能向上の保証ではない。Radeon 780M の実 Vulkan/ROCm、CUDA、Metal、Windows/macOS/arm64 の配布・実機動作は未検証。GPU SDK や実機のない環境で数値を推定しない。

## 通常 CI と手動 GPU build

- beta/Test Build/release の既存 workflow から GPU SDK setup、GPU CMake target、GPU module の package step を追加しない。CPU の通常 build は現在の対象 OS と baseline CPU 条件を維持し、GPU build を待たず完了させる。
- 独立した `workflow_dispatch` workflow を将来追加する。入力は backend（Vulkan/CUDA/ROCm）、対応 OS/arch、SDK/toolchain image と版、対象 GPU architecture、固定 llama.cpp revision と build options とする。PR ごとに自動起動しない。手動実行の目的は module を生成して compatibility key を確定すること。
- GPU build は同一 revision の llama.cpp source から CPU module と GPU module を作る。module だけを別の llama.cpp revision で作らない。CMake options は記録し、Linux module に build-directory RUNPATH を残さない。互換条件は matrix spec の「再利用キーに入れる固定条件」をそのまま使う。
- module が CPU 本体と安全にロードできることを確認できない OS/arch は artifact を公開しない。GitHub-hosted runner が SDK または実 GPU を持たない場合、ビルド成功を実機確認と扱わず、実機検証手順を記録して成果物を experimental と表示する。

## 再利用成果物、互換キー、再生成

- 成果物は同一 key のものを immutable artifact として永続保管し、beta/Test Build/release の build は key から取得して再ビルドを省略する。通常配布物への取り込みは、対象 OS/arch と runtime 条件を明記できる場合に限る。GitHub Actions の短期 run artifact は永続保管先にしない。将来の実装ではバージョン付き GitHub Release asset または同等の永続保管を使い、削除・差し替えを避ける。
- key は完全一致とし、少なくとも llama-cpp-rs commit、同梱 llama.cpp commit、OS・arch・target triple/ABI、C/C++ compiler・runtime・toolchain、Rust build 側との対応、`GGML_BACKEND_DL` 等の ABI 関連 CMake 値、release/debug 構成と有効機能、GPU backend、SDK/header/compiler の版、GPU architecture、必要な runtime major を含める。`GGML_MAX_NAME` など ABI に影響する define も記録する。互換性の範囲指定や「近い版」の再利用はしない。
- key の入力または build script/options が変わったとき、upstream llama.cpp revision を更新したとき、依存する ABI/toolchain/SDK の版を更新したときは再生成する。再利用時は manifest の key が要求 key と完全一致すること、checksum が一致することをロード前に確認する。`api_version` や SONAME だけで検証を代替しない。
- manifest は機械可読 JSON とし、schema version、上記 key 全項目、backend 名、相対 artifact path、SHA-256、build workflow/run と source revision、runtime prerequisites、license/notice file path、検証状態（build-only / software Vulkan / real GPU）を記録する。manifest 自体の checksum は release metadata に記録するか署名付き provenance で保護する。artifact archive 内の paths は固定し、絶対 build path を含めない。
- manifest と checksum の照合は信頼していない成果物を dynamic loader に渡す前に行う。照合不一致・manifest 欠落・CPU module 欠落なら GPU module をロードせず、CPU backend で継続する。ディレクトリ全走査で未検証ファイルを `dlopen` しない。探索先固定と登録確認は #1437 の採用時対策に従う。

## パッケージとライセンス

- 標準パッケージ: CPU 対応の本体と必須 CPU backend。macOS は同じ build で生成した Metal backend を bundle の署名前に含める候補。全 OS で GPU SDK/runtime を通常 build の必須条件にしない。
- GPU パッケージ: 対応 OS/arch ごとの独立 archive/package とし、CPU module を含む完全な backend set、manifest、SHA-256 checksum、第三者ライセンス notice、runtime 導入条件を入れる。本体との完全一致 key を要求する。Linux の共有ライブラリはアプリ専用ディレクトリに置き、Windows DLL 探索と macOS bundle/signing の条件は matrix spec に従う。FreeBSD は #1377 の後に再検討する。
- llama.cpp/ggml は MIT。CMake で別 build した module は `cargo about` に含まれないため、module 配布物にも MIT notice を明示する。Vulkan headers 等の notice も同梱する。CUDA runtime/cuBLAS DLL または static runtime を再配布する場合は NVIDIA EULA の対象部品と条件を確認するまで同梱しない。ROCm/Vulkan loader/driver はシステム提供を前提とする。モデルは従来どおり同梱しない（D098）。
- サイズと時間の根拠は matrix spec の実測値に限る。Linux x86_64 の Vulkan module は約 40.9 MB（約 5.0 MB zstd）、別 build 約 86 秒の実測があり、通常 CI から外す根拠になる。CUDA/ROCm module の自前 build 時間とサイズ、本番 `dist` profile の効果は未測定である。

## 既存 Issue との接続

- [Issue #1392](https://github.com/koshian/cayenchat/issues/1392) は Translator の選択 backend と実動 backend、GPU 初期化失敗時の CPU fallback を実装する。CPU backend を常に利用可能とし、信頼した backend directory からのロードに必要な境界を提供する。
- [Issue #1393](https://github.com/koshian/cayenchat/issues/1393) は設定と通常配布を仕上げる。通常 workflow は GPU SDK/module build から独立させ、CPU 標準 package と macOS Metal、手動 GPU artifact workflow、manifest/key/checksum による成果物再利用をこの spec に沿って実装する。CUDA/ROCm は runtime 前提とライセンス確認を満たす独立 package に限定する。

workflow・配布物・コードへの反映は後続の実装とレビューを経て行う。この spec の提案だけでは GPU backend の実機サポートを宣言しない。
