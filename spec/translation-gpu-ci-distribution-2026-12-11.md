# 翻訳 backend の CI と配布設計（2026-12-11）

Issue #1439（親 #1428 の 3/3）の設計記録。根拠となる PoC と互換性・コスト調査は [`translation-dynamic-backends-poc-2026-12-11.md`](translation-dynamic-backends-poc-2026-12-11.md)（#1437）と [`translation-gpu-backend-matrix-2026-12-11.md`](translation-gpu-backend-matrix-2026-12-11.md)（#1438）を参照。本番 workflow、設定、配布物、コードはこの Issue では変更しない。

**改訂（#2065）**: 下の方針のうち「通常の workflow は GPU SDK を導入せず GPU module をビルドしない」「GPU module は通常配布に含めない」は CayenChat のパッケージにだけ残る。Cayenslate の Linux・Windows x86_64 の通常パッケージは Vulkan module をビルドして同梱する（D130、下の「実装状況（#2065）」）。

## 方針

- 通常の beta、Test Build、release workflow は GPU SDK を導入せず、GPU module をビルドしない。既定で全利用者に配るのは CPU backend を含む本体である。macOS の Metal は OS 標準 framework を使い、本体と同じ build の成果物として bundle に含める候補とする。Metal の実機動作は未検証であり、保証は別途実機確認後に行う。
- Linux x86_64 の PoC では `dynamic-backends` の本体と、別 CMake build の Vulkan module を組み合わせて動作した。CPU 本体から GPU SDK 依存を切り離すことは可能である。ただし固定版では CPU 自体も module になり、CPU module は必須。通常成果物には本体と同じ llama.cpp build から作った CPU module を含める。
- CUDA と ROCm/HIP は、SDK・toolchain が必要な独立 workflow と独立パッケージの候補とする。Vulkan も同じ仕組みで独立配布できるが、各 OS/arch の実機検証が済むまでは実験用成果物に限る。既定の本体が GPU module を探して見つからなくても、同梱の検証済み CPU module で CPU 翻訳できることを保つ。
- CUDA/HIP/Vulkan runtime と GPU driver は原則としてシステムに任せ、パッケージに含めない。Windows では CUDA/HIP runtime DLL の探索先が別途必要で、module の隣に置くだけでは見つからない。配布設計では利用者が公式 SDK/runtime を導入する前提を明示する。ドライバーは配布しない。Metal は OS framework を使う。
- この設計は GPU 対応や性能向上の保証ではない。Radeon 780M の実 Vulkan/ROCm、CUDA、Metal、Windows/macOS/arm64 の配布・実機動作は未検証。GPU SDK や実機のない環境で数値を推定しない。

## 通常 CI と手動 GPU build

- beta/Test Build/release の既存 workflow から GPU SDK setup、GPU CMake target、GPU module の package step を追加しない。CPU の通常 build は現在の対象 OS と baseline CPU 条件を維持し、GPU build を待たず完了させる。
- 独立した `workflow_dispatch` workflow を将来追加する。入力は backend（Vulkan/CUDA/ROCm）、対応 OS/arch、SDK/toolchain image と版、対象 GPU architecture、固定 llama.cpp revision と build options とする。PR ごとに自動起動しない。手動実行の目的は module を生成して compatibility key を確定すること。
- GPU build は同一 revision の llama.cpp source から CPU module と GPU module を作る。module だけを別の llama.cpp revision で作らない。CMake options は記録し、Linux module に build-directory RUNPATH を残さない。互換条件は matrix spec の「再利用キーに入れる固定条件」をそのまま使う。
- module が CPU 本体と安全にロードできることを確認できない OS/arch は artifact を公開しない。GitHub-hosted runner が SDK または実 GPU を持たない場合、ビルド成功を実機確認と扱わず、実機検証手順を記録して成果物を experimental と表示する。

## C++ core の扱いと Rust binding

ここでいう C++ core は、本体がリンクする llama.cpp（`dynamic-backends` 採用時は `libllama`・`libggml`・`libggml-base` と必須の CPU module、現行は静的リンクの llama.cpp）を指す。

- **GPU module は通常 CI から切り離せ、Rust binding の変更は要らない。** 固定版 llama-cpp-rs（commit `0364f5da1c6a6ee37f507031f116ce4a09b28594`）のまま、`dynamic-backends` の本体に別 CMake build の module をロードできた（#1437 の実測、Linux x86_64）。
- **C++ core はこの設計では通常 CI から切り離さない。** beta/Test Build/release の build は従来どおり `llama-cpp-sys-2` の build script が固定版同梱の llama.cpp を CMake でビルドする。固定版の build.rs は常に同梱ソースを CMake でビルドし（`config.build()`）、ビルド済みの `libllama` を指定してリンクする入力を持たない（コード読み）。`system-ggml` feature（`LLAMA_USE_SYSTEM_GGML=ON`）は外部の ggml を `find_package(ggml)` で使うが、`libllama` は毎回ビルドする。`dynamic-backends` の CPU variant や `GGML_BACKEND_DIR` との組み合わせは確かめていない（未検証）。FFI binding は生成済みのファイルを使うため、build 時に bindgen や libclang は要らない。毎回のコストは C++ のビルドだけである。
- C++ core まで切り離すには binding の変更が要る。build.rs に、ビルド済み core の場所を受け取り CMake build を飛ばす入力を足す。これは #1437 の選択肢 C の拡張で、上流への提案か fork になる。その場合は core もこの spec の互換キー・manifest・checksum の対象になる。短縮できるのは matrix の測定で `llama-cpp-sys-2` の build script 150.0 s（現行構成）または 170.9 s（14 variant）で、クリーンビルド全体 351.5 s のクリティカルパス上にある。固定版の更新と上流の採否に依存するため、この設計の前提にしない。通常 build の時間が問題になった場合は、binding を変えない cargo build キャッシュ（`target` の再利用など）と比べてから決める。matrix の再利用ビルドでは `llama-cpp-sys-2` は再ビルドされなかった。
- **採用する binding 方針は #1437 の選択肢 A。** 固定版の `llama-cpp-2` に `dynamic-backends` feature を足し、同じ rev の `llama-cpp-sys-2` を直接の依存に加える。binding のソースと固定版は変えない。必要な変更は CayenChat 側（`cayenchat-translate`）にある。`ggml_backend_reg_count()` が 0 なら `LlamaBackend::init` を呼ばない。manifest で照合したファイルだけを sys 関数 `ggml_backend_load(path)` で個別にロードする。これで `load_backends_from_path` の非 UTF-8 パスでの panic とディレクトリ走査も避けられる。選択肢 C の上流修正は A の回避コードを減らす改善として、必要になった時点で検討する。B（本体 build ごとに GPU SDK が要る）と D（本体が GPU runtime にリンクする）は採らない。
- target ごとの制約: Windows ARM64 では固定版の `dynamic-backends` がビルドできない（matrix）。binding を変えない方針のもとでは、Windows ARM64 は現行の静的リンクのままとし、GPU module を提供しない。`GGML_BACKEND_DL=ON` を環境変数で渡す回避は未検証で、成立を確かめるまで採らない。FreeBSD は #1377 の後に再検討する。

## 再利用成果物、互換キー、再生成

**適用範囲**: この節の key は、CPU module を含む完全な backend set を成果物とする場合のもの。Cayenslate の通常 package に backend を足す追加 package（CUDA、ROCm/HIP。親 [#2108](https://github.com/koshian/cayenchat/issues/2108)）は別の形式で、互換条件は通常版の `CAYENCHAT_BACKEND_KEY` の完全一致であり、追加する GPU backend・SDK・GPU architecture は key ではなく package 識別情報に記録する。「追加 GPU package の互換条件と形式」節（[#2109](https://github.com/koshian/cayenchat/issues/2109)）を参照。

- 成果物は同一 key のものを immutable artifact として永続保管し、beta/Test Build/release の build は key から取得して再ビルドを省略する。通常配布物への取り込みは、対象 OS/arch と runtime 条件を明記できる場合に限る。GitHub Actions の短期 run artifact は永続保管先にしない。将来の実装ではバージョン付き GitHub Release asset または同等の永続保管を使い、削除・差し替えを避ける。
- key は完全一致とし、少なくとも llama-cpp-rs commit、同梱 llama.cpp commit、OS・arch・target triple/ABI、C/C++ compiler・runtime・toolchain、Rust build 側との対応、`GGML_BACKEND_DL` 等の ABI 関連 CMake 値、release/debug 構成と有効機能、GPU backend、SDK/header/compiler の版、GPU architecture、必要な runtime major を含める。`GGML_MAX_NAME` など ABI に影響する define も記録する。互換性の範囲指定や「近い版」の再利用はしない。
- key の入力または build script/options が変わったとき、upstream llama.cpp revision を更新したとき、依存する ABI/toolchain/SDK の版を更新したときは再生成する。再利用時は manifest の key が要求 key と完全一致すること、checksum が一致することをロード前に確認する。`api_version` や SONAME だけで検証を代替しない。
- manifest は機械可読 JSON とし、schema version、上記 key 全項目、backend 名、相対 artifact path、SHA-256、build workflow/run と source revision、runtime prerequisites、license/notice file path、検証状態（build-only / software Vulkan / real GPU）を記録する。manifest 自体の checksum は release metadata に記録するか署名付き provenance で保護する。artifact archive 内の paths は固定し、絶対 build path を含めない。
- manifest と checksum の照合は信頼していない成果物を dynamic loader に渡す前に行う。GPU module の照合不一致・欠落ならその module をロードせず、照合できた CPU module で継続する。CPU module が欠落・照合不一致、または manifest が欠落・破損しているときは、照合なしでロードせず、翻訳を理由付きの `Error::Engine` で使えないことにする（翻訳以外には影響させない）。CPU module は本体と同じビルドで同梱するので、これは壊れたインストールの扱いである（メンテナー決定 A、D121）。通常の配布物に CPU module と manifest を必ず入れること、動的構成のビルド修正は #1469 で扱う。ディレクトリ全走査で未検証ファイルを `dlopen` しない。探索先固定と登録確認は #1437 の採用時対策に従う。

## パッケージとライセンス

**適用範囲**: 下の「GPU パッケージ」は、CPU module を含む完全な backend set を単独で配る形式を指す。Cayenslate の追加 package はこれに当たらず、`backends.d/<backend>/` に追加分だけを置き、共通ライブラリと CPU module は通常版のものを使う（「追加 GPU package の互換条件と形式」節、[#2109](https://github.com/koshian/cayenchat/issues/2109)）。追加 package の節は完全な backend set の形式を置き換えるものではない。

- 標準パッケージ: CPU 対応の本体と必須 CPU backend。macOS は同じ build で生成した Metal backend を bundle の署名前に含める候補。全 OS で GPU SDK/runtime を通常 build の必須条件にしない。
- GPU パッケージ: 対応 OS/arch ごとの独立 archive/package とし、CPU module を含む完全な backend set、manifest、SHA-256 checksum、第三者ライセンス notice、runtime 導入条件を入れる。本体との完全一致 key を要求する。Linux の共有ライブラリはアプリ専用ディレクトリに置き、Windows DLL 探索と macOS bundle/signing の条件は matrix spec に従う。FreeBSD は #1377 の後に再検討する。
- llama.cpp/ggml は MIT。CMake で別 build した module は `cargo about` に含まれないため、module 配布物にも MIT notice を明示する。Vulkan headers 等の notice も同梱する。CUDA runtime/cuBLAS DLL または static runtime を再配布する場合は NVIDIA EULA の対象部品と条件を確認するまで同梱しない。ROCm/Vulkan loader/driver はシステム提供を前提とする。モデルは従来どおり同梱しない（D098）。
- サイズと時間の根拠は matrix spec の実測値に限る。Linux x86_64 の Vulkan module は約 40.9 MB（約 5.0 MB zstd）、別 build 約 86 秒の実測があり、通常 CI から外す根拠になる。CUDA/ROCm module の自前 build 時間とサイズ、本番 `dist` profile の効果は未測定である。

## 既存 Issue との接続

- [Issue #1392](https://github.com/koshian/cayenchat/issues/1392) は Translator の選択 backend と実動 backend、GPU 初期化失敗時の CPU fallback を実装する。CPU backend を常に利用可能とし、信頼した backend directory からのロードに必要な境界を提供する。
- [Issue #1393](https://github.com/koshian/cayenchat/issues/1393) は設定と通常配布を仕上げる。通常 workflow は GPU SDK/module build から独立させ、CPU 標準 package と macOS Metal、手動 GPU artifact workflow、manifest/key/checksum による成果物再利用をこの spec に沿って実装する。CUDA/ROCm は runtime 前提とライセンス確認を満たす独立 package に限定する。Rust binding は固定版のまま選択肢 A で実装し、C++ core は通常 build で従来どおりビルドする（上の「C++ core の扱いと Rust binding」）。Windows ARM64 は静的リンクを維持する。

workflow・配布物・コードへの反映は後続の実装とレビューを経て行う。この spec の提案だけでは GPU backend の実機サポートを宣言しない。

## 実装状況（#1467）

manifest を検証してから module をロードする部分は、`cayenchat-translate` の opt-in の動的構成（Cargo feature ではなく `RUSTFLAGS="--cfg cayenchat_dynamic_backends"`。`--all-features` では有効にならない）として実装済み（`backends.rs`、`modules.rs`、D121）。manifest は `manifest.json`（`schema`、`key`、`modules[{backend, path, sha256}]`、`path` は信頼ディレクトリ直下のファイル名）で、信頼ディレクトリは実行ファイルの隣の `backends`（Linux で実行ファイルが `bin` という名前のディレクトリにあるときは `../lib/cayenchat/backends`、#1481。macOS の app bundle では `Contents/Resources/backends`、#1480）。key は build 時の環境変数 `CAYENCHAT_BACKEND_KEY` で、packaging（#1469）が互換性に効く全項目（llama.cpp rev、target ABI、CMake 設定、profile）を記録して渡す。未設定なら module は一切信頼しない。CPU の登録と CPU device の存在を確認した後、GPU を使う翻訳が最初に要求されたときに GPU module を 1 つずつロードし、GPU の不一致・失敗は飛ばして CPU で継続する。CPU で翻訳するだけのプロセスは GPU module をロードしない（#2065。ドライバーが落ちても CPU に切り替えれば翻訳できる）。ggml の device 配列は登録と列挙の間に排他がないので、公開 API の `engine_devices` は翻訳ワーカーと同じプロセス共通の `SLOT`（モデルを同時に 1 つにする #1189 のもの）を、backend の初期化前から列挙が終わるまで持つ。待たずに取り、モデルのロード中・保持中（アイドル解放まで）と別の列挙中は `Error::Engine` を返す。ワーカーは列挙の終了を待ってからロードする（#2121）。

通常の `llama` build は従来どおり静的リンクで、CPU は常に使える。動的構成では CPU も module のため、manifest が欠落・不一致、または CPU module が検証・登録できないときは何もロードせず、ローカル engine は `Error::Engine` を返す（外部サーバー backend は影響を受けない）。固定版 binding の `build.rs` は共有ライブラリの build で `OUT_DIR` の深さから target ディレクトリを決めるため Cargo 1.100 の新しい配置では失敗する。#1469 は cfg を有効にする際に、この配置でも通る build 構成を用意する。

## 実装状況（#1469）

- **通常 workflow**: `beta-release.yml`、`test-build.yml`、`release.yml` と `package.yml` に GPU SDK の導入も GPU module の build もない。`scripts/backends/test.sh`（CI の最初の job）がこれらに GPU backend、SDK、`gpu-modules` の語がないことを確かめる。
- **Linux x86_64 の通常 package は動的構成**（`package.yml`）。`RUSTFLAGS` で `cfg(cayenchat_dynamic_backends)` を有効にし、`scripts/backends/package-key.sh` の key（llama-cpp-rs の rev、llama.cpp の commit、target、runner image、C++ compiler の版、profile、GGML_* の指定）を `CAYENCHAT_BACKEND_KEY` として本体に渡す。build の JSON 出力から `llama-cpp-sys-2` の `out_dir` を取り（Cargo の出力階層に依存しない）、`scripts/backends/collect.sh` が同じ build の `libllama`/`libggml`/`libggml-base`（soname の実ファイル）と CPU module の全 variant を、manifest・SHA-256・llama.cpp の MIT notice 付きの `backends` にする。variant のどれか(一覧は `scripts/backends/linux-x86_64-cpu-variants.txt`)かライブラリが欠ければ package を作らない(#1486)。llama.cpp の更新で variant が変われば一覧も直す。deb は `/usr/bin/cayenchat`、`/usr/lib/cayenchat/lib*.so.1`、`/usr/lib/cayenchat/backends/` に置き（FHS と Debian の慣習に合わせ、`/usr/bin` にサブディレクトリを作らない、#1481）、本体は DT_RPATH `$ORIGIN/../lib/cayenchat` を持つ（RUNPATH はライブラリへ継承されず、`libllama` が `libggml` を探せないため RPATH にする）。
- **Cargo 1.100 の配置**: binding の build script は `OUT_DIR` から 3 つ上を target ディレクトリとし、その下の `deps` に共有ライブラリを hard link する。1.100 では 3 つ上が `target/<profile>/build` になり `deps` がなく失敗する（再現済み）。`package.yml` は build 前に `target/<profile>/build/deps` を作って回避する。binding の修正（#1437 の選択肢 C）までの暫定であり、1.99 の配置でも無害である。Cargo 1.100 で release build、`collect.sh`、`cargo deb`、展開した deb の `ldd`（`libllama` などが `../lib/cayenchat` から解決）まで通した。展開した deb の本体を Xvfb で起動し、2B モデルの CPU 翻訳ができること（`backends` の zen4 variant が読み込まれる）も確かめた。CI の runner が作った package での確認と、静的構成との速度・メモリ比較は未了である。
- **他の OS の通常 package**: Windows x86_64 は #1479、macOS ARM64（Metal を含む）は #1480（下の節）で扱う。Windows ARM64 は設計どおり静的リンクを維持する。
- **依存関係の解決**: cargo-deb は `dpkg-shlibdeps` に引数を渡せず、`$ORIGIN` の RPATH の先にある package 自身のライブラリを見つけられないと、警告だけで `Depends` が空の deb を作る。`package.yml` は `scripts/backends/shlibdeps/dpkg-shlibdeps` を PATH の先頭に置いて場所を渡し、できた deb の `Depends` に `libc6` と `libxkbcommon0` がなければ失敗する。
- **古い ref の Test Build**: `scripts/backends` がない ref は、従来どおり静的リンクで package する。#1481 より前の ref は module を実行ファイルの隣に探すため、`/usr/bin/backends/` に置く（ref の `crates/ui/Cargo.toml` の配置で判別する）。
- **GPU module との key**: 手動 workflow の module は素の CMake（`cmake-options.txt`）で作るため、通常 package（binding の CMake 設定）とは key が一致せず、現時点では通常 package に読み込まれない。両者の構成を揃える作業は GPU の選択 UI と一緒に扱う。
- **手動 GPU module workflow**: `.github/workflows/gpu-modules.yml`（`workflow_dispatch` のみ）。保管する一式は Linux x86_64 の Vulkan だけ。CUDA と ROCm の追加 module は別の job で、下の「CUDA 追加 module」「ROCm/HIP 追加 module」。runtime DLL と driver は同梱しない。
  - key は `scripts/backends/linux-key.sh`（`key.sh`）が `NAME=VALUE` の一覧を 1 行にしたもので、llama-cpp-rs の rev、llama.cpp の commit、target、runner image、C++ compiler・CMake・glslc・Vulkan header の版、backend、GPU architecture、profile、CMake options を含む。CMake options は `scripts/backends/cmake-options.txt` の SHA-256 で、build の configure も同じ一覧から作る（`cmake-args.sh`）ので、設定を変えれば key が変わる（OpenMP は OFF）。key の id（SHA-256 の先頭 32 桁）は保管名にだけ使い、再利用は key 全体の完全一致で決める。
  - 成果物（CPU module 全 variant、GPU module、`manifest.json`、各 SHA-256、llama.cpp の MIT notice）は `gpu-modules-linux-x86_64-<id>` という GitHub Release（pre-release）に `modules.tar.gz` として置く。同じ key の release があれば、まず `modules.tar.gz.sha256` で archive 全体を照合してから展開し、`scripts/backends/select.sh` が manifest 全体の解析、key の完全一致、CPU module と要求 backend の存在、全ファイルの SHA-256、notice の一致を確かめ、通れば build せず再利用する。通らなければ上書きせず失敗する。release の有無は「release not found」だけを未作成とし、API 障害は失敗にする。build job は読み取り権限だけで、`contents: write` は build を実行しない publish job にだけあり（key ごとに直列化、公開前に再照合）。
  - module の RUNPATH に build ディレクトリが残っていないことを build 後に確かめる。manifest の `verification` は `build-only`（GPU のない hosted runner）で、実 GPU での確認後に別途更新する。
  - 動作確認（`scripts/backends/test.sh`）は key の生成、manifest の生成、key 一致・不一致・改ざん・module 欠落・CPU module なし・パス逸脱での選択を fake module で調べる。workflow 自体の実行（Release 作成と再利用）は、`workflow_dispatch` の実行が要るためこの変更では未実行である。

## 実装状況（#1479）

- Windows x86_64 の通常 package は同じ `llama-cpp-sys-2` build の動的構成にする。key には Windows MSVC target、runner image、MSVC toolset、profile、llama.cpp revisions と GGML flags を含める。Windows ARM64 は静的リンクを維持する。
- `scripts/backends/collect-windows.ps1` は build の `bin` から `llama.dll`、`ggml.dll`、`ggml-base.dll`、`backends` から全 `ggml-*.dll` を集める。CPU バリアントが `scripts/backends/windows-cpu-variants.txt`（固定版の MSVC build が作る 9 種類。llama.cpp を更新するときに合わせる）と一致しない場合は失敗し、全 module の SHA-256、完全 key と MIT notice を持つ manifest を生成する。ZIP は共有 DLL を実行ファイルの隣、module と manifest と notice を `backends/` に置く。
- package job は ZIP を日本語を含むフォルダーに展開し、配置、manifest/key、CPU バリアントの一覧、module と manifest の完全一致、全 checksum、`cayenchat.exe` の起動（`translate --help`）、アプリと同じ DLL 探索制限での core DLL と backend DLL の解決、`ggml-cpu-x64.dll` の ggml への登録を検証する。
- **確認状況**: Windows runner の Test Build（`f0aa8dee`）で package job の上記の検証が通った。同じ ZIP を Windows x86_64 の実機で、ASCII だけと日本語を含むフォルダーに展開し、どちらも起動と CPU 翻訳ができた（2026-12-13）。確認は 1 台だけで、他の CPU で選ばれる variant の読み込みと、静的構成との速度・メモリ比較は行っていない。
- 収集スクリプトがない ref の Test Build は、従来どおり静的リンクで package する。

## 実装状況（#1480）

- **macOS ARM64 の通常 package は動的構成**（`package.yml`）。Linux と同じく `cfg(cayenchat_dynamic_backends)` と `package-key.sh` の key（C++ compiler の版は Apple clang の `-dumpversion`）で build し、`collect.sh` が同じ build の `libllama`・`libggml`・`libggml-base`（soname の実ファイル。固定版では `.1.dylib`。収集も展開後の検査も番号を決め打ちせず、各 1 個であることを求める）、CPU module の全 variant（`apple_m1`、`apple_m2_m3`、`apple_m4`）と Metal module（`libggml-metal.so`。macOS でも module の拡張子は `.so`）を集める。library、CPU variant のどれか(一覧は `scripts/backends/macos-cpu-variants.txt`)、Metal module が欠ければ package を作らない。llama.cpp の更新で variant が変われば一覧も直す。Metal の shader は module に埋め込まれる。
- **bundle の配置**: library は `Contents/Frameworks`（本体の rpath は `@executable_path/../Frameworks`）、module・`manifest.json`・llama.cpp の MIT notice は `Contents/Resources/backends`。`Contents/MacOS` には署名済みの code しか置けないため、bundle の中の本体はこのディレクトリを探す（それ以外の起動では実行ファイルの隣の `backends`）。
- **署名と checksum の順**: 署名はファイルを書き換えるので、`collect.sh` が library と module を ad-hoc 署名してから module の SHA-256 を取る。bundle の署名（`--deep` を付けない）はそれらを書き換えない。
- **package の検証**（`scripts/backends/verify-macos-bundle.sh`）: zip から展開した bundle で、manifest の key・checksum・全 CPU variant と Metal の module・notice、manifest と module の一致、`codesign --verify`（bundle 全体と各 binary）、依存ライブラリと rpath が bundle の中か OS 標準の場所だけであること（`check-macho.sh`。許可した形以外の rpath と `otool` の失敗は拒否する）、本体が起動すること（`translate --help`。window は開かない）、ggml が bundle から CPU と Metal を登録できることを確かめ、失敗すれば package を失敗させる。
- **未確認**: この workflow の macOS runner での実行は Test Build を待つ。実機での起動、CPU と Metal の翻訳（登録は確かめるが推論は確かめない）、静的構成との速度・メモリ比較は行っていない。
- 検証スクリプトがない ref の Test Build は、従来どおり静的リンクで package する。

## 実装状況（#2065）

- **Cayenslate の Linux x86_64 `.deb` と Windows x86_64 `.zip`** は動的構成で、CPU module の全 variant と Vulkan module を同梱する（`cayenslate-package.yml`）。通常配布でビルドしてよい理由は D130。GPU module の失敗が止めるのは Cayenslate の配布だけで、CayenChat の通常 workflow には GPU SDK も GPU module もないままにする（`scripts/backends/test.sh`）。保管した module の再利用（#2033）は前提にしない。
- **Vulkan module は本体と同じ build で作る。** `--cfg cayenchat_vulkan` が固定版 binding の `vulkan` feature を足し、CPU module と同じ CMake build から `libggml-vulkan.so` / `ggml-vulkan.dll` ができる。`gpu-modules.yml` の別の CMake build は使わない（設定が本体と違い、key を揃えられないため）。同 workflow からは導入するツール（`libvulkan-dev`、`glslc`、`spirv-headers`）を使う。Windows は版と SHA-256 を固定した LunarG SDK を `copy_only=1` で導入する（runner へは何も登録しない）。CMake のジェネレーターは Ninja にする（Visual Studio では shader generator の install が configure より先に走り失敗する）。
- **key** は `scripts/backends/build-key.sh`（`package-key.sh`）で、Vulkan の版を `vulkan=` として加える。収集は `collect-build.sh`（CayenChat の `package.yml` と共用）。
- **配置**: library は実行ファイルの隣（`/usr/lib/cayenslate/`。DT_RPATH `$ORIGIN`）、module・manifest・notice はその下の `backends/`。CayenChat や Debian の ggml とは共有しない。Vulkan loader と driver は同梱せず、`.deb` は `libvulkan1` を `Recommends` にする。
- **CI の確認**は `cayenslated --check-engine [gpu]`（model を読まずに CPU または GPU の翻訳と同じように engine を起動し、device を表示する）。Linux は Vulkan のない clean container に `.deb` を入れてどちらも CPU だけになること、loader と Mesa のソフトウェア driver を入れると `gpu` のときだけ Vulkan module が読み込まれることを確かめる。Windows は展開した zip で、runner の loader がある状態（GPU driver なし）では `gpu` の有無の両方、その `vulkan-1.dll` の名前を変えた状態では `gpu` 指定で、CPU を利用できることを確かめる。**CI では model を取得せず、翻訳も license への自動同意もしない**（#2065 で決定。PLaMo Community License への同意が要る）。CI の成功は実機確認の代わりにしない。
- **実機で未確認**（配布パッケージで確認し、CI の結果とは分けて記録する）: Vulkan のない環境での CPU 翻訳（Linux / Windows x86_64）、実 GPU での翻訳と実行デバイスの表示、CPU との速度比較（内蔵 GPU を含む）、driver の異常で `cayenslated` が落ちた後の CPU への切り替え。
- Windows ARM64 は固定版 binding が CPU の動的 build に対応せず、静的リンクのままとする。

## 追加 GPU package の互換条件と形式（#2109、2026-12-31）

Cayenslate の追加 package（CUDA、ROCm/HIP。親 #2108）の前提。Linux x86_64 の Vulkan を代わりに使って確かめた。CUDA、ROCm、Windows、実 GPU は確かめていない。

### 結論

- 通常版と同じ手順（`cargo build` の binding 経由、`build-key.sh`）を**同じ toolchain image** で別の checkout から実行すれば、完全キーが一致し、そのモジュールを通常版の本体に読み込める。
- **現行の workflow のままでは、後から作る追加 package の一致を保証できない。** key の `image=` は hosted runner の image 版で、workflow から版を選べない。`ubuntu24` の image はおよそ週次で更新される（11/16、11/23、11/30 に release。2026-12-25〜31 に確認した通常版の Linux build はすべて `20261129.29.1`）。更新後の別 build は別の key になる。
- 素の CMake を使う `gpu-modules.yml` は別の key（`cmake=`、`cmake_options_sha256=` 等を持ち `build=binding-dynamic-backends` がない）になるので、追加 package の build には使わない。

### 試験結果

A は通常版に相当する本体、B は別の clone・別の path・別の `CARGO_HOME` と `target` で作った独立 build。どちらも `ubuntu:24.04` から作った同じ image のコンテナー内（g++ 13.3.0、CMake 3.28.3、`libvulkan-dev` 1.3.275.0、glslc 2023.8、llama-cpp-rs `8540b18e`、llama.cpp `1579b025`、profile `release`）。GUI（`cayenslate-gui`）は build していない。GitHub の hosted runner 上では実行していない。

| 確認 | 結果 |
|---|---|
| A と B の key | 全体が一致（`image=oci-ubuntu24.04-32d1bfecc270`） |
| A と B の binary | 一致しない（build path が入る）。checksum は各 build の実物から作る |
| `libggml-vulkan.so` の依存 | `libggml-base.so.1`、`libvulkan.so.1` 等。RPATH/RUNPATH なし |
| A から自身の Vulkan module を除いて `--check-engine gpu` | CPU だけ |
| B の module を `select.sh`（A の key）で照合して追加 | 受理。`Vulkan: llvmpipe` が出る。読込元は `backends/libggml-vulkan.so`（SHA-256 は B のもの）、`libggml-base.so.1` は本体の隣のもの |
| 同じ構成で `--check-engine`（CPU） | Vulkan を読み込まない |
| 追加分を取り除く | CPU だけに戻る |
| C（`debian:13`、g++ 14.2.0）で作った一式を `select.sh`（A の key）で照合 | 拒否（`key differs`） |
| C の一式をそのまま A に置く | engine が `manifest is for another build` で起動しない |

llvmpipe は software driver なので、実 GPU の確認ではない。本体はまだ追加 directory を読まないため、B の確認では module と manifest の 1 行を本体の `backends/` に加えた（下の形式の読込は #2110）。

### 再現手順

repository の root で実行する。作業物は `target/tmp/2109/` に置く。

```sh
mkdir -p target/tmp/2109/image
cat > target/tmp/2109/image/Containerfile <<'EOF_C'
ARG BASE
FROM ${BASE}
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
    build-essential cmake git jq curl ca-certificates pkg-config libvulkan-dev glslc spirv-headers \
    libfontconfig1-dev libxcb1-dev libxkbcommon-dev libxkbcommon-x11-dev
ENV RUSTUP_HOME=/opt/rustup CARGO_HOME=/opt/cargo PATH=/opt/cargo/bin:/usr/sbin:/usr/bin:/sbin:/bin
RUN curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain 1.99.1
EOF_C
cat > target/tmp/2109/image/build.sh <<'EOF_B'
#!/usr/bin/env bash
# cayenslate-package.yml の Linux の key、build、収集、照合
set -euo pipefail
export GGML_SSE42=OFF GGML_AVX=OFF GGML_AVX2=OFF GGML_BMI2=OFF GGML_FMA=OFF GGML_F16C=OFF
export BUILD_PROFILE=release
export VULKAN_VERSION="$(dpkg-query -W -f='${Version}' libvulkan-dev)+glslc-$(dpkg-query -W -f='${Version}' glslc)"
./scripts/backends/build-key.sh > backend-key.txt
export CAYENCHAT_BACKEND_KEY="$(sed -n 1p backend-key.txt)"
export RUSTFLAGS='--cfg cayenchat_dynamic_backends --cfg cayenchat_vulkan -C link-arg=-Wl,--disable-new-dtags -C link-arg=-Wl,-rpath,$ORIGIN'
mkdir -p "target/$BUILD_PROFILE/build/deps"
cargo build --profile "$BUILD_PROFILE" --locked -p cayenslate -p cayenslated --features cayenslated/llama \
  --message-format=json-render-diagnostics > build-messages.json
./scripts/backends/collect-build.sh build-messages.json "$CAYENCHAT_BACKEND_KEY" target/backend-package
./scripts/backends/select.sh "$CAYENCHAT_BACKEND_KEY" target/backend-package/backends vulkan
EOF_B
chmod +x target/tmp/2109/image/build.sh
podman build -t cayenslate-2109 --build-arg BASE=docker.io/library/ubuntu:24.04 target/tmp/2109/image
id=$(podman image inspect cayenslate-2109 --format '{{.Id}}' | cut -c1-12)
# 別々の clone と path で 2 回 build する
for s in a b; do
  git clone -q --no-hardlinks . target/tmp/2109/$s/src
  dir=/work; [ $s = b ] && dir=/srv/addon
  podman run --rm -e ImageOS=oci-ubuntu24.04 -e ImageVersion=$id -e CARGO_HOME=$dir/cargo-home \
    -v "$PWD/target/tmp/2109/$s:$dir" -v "$PWD/target/tmp/2109/image:/opt/check:ro" \
    -w $dir/src cayenslate-2109 /opt/check/build.sh
done
cmp target/tmp/2109/{a,b}/src/backend-key.txt
```

拒否の例（C）は `BASE=docker.io/library/debian:13`、`ImageOS=oci-debian13` で同じ image と build を作る。読込は、`libvulkan1`・`mesa-vulkan-drivers`・`jq` を入れた別の `ubuntu:24.04` コンテナーに A の `cayenslated`、`target/backend-package/lib/*`、`backends/` を置いて行う。

```sh
# /test/app に本体、/a と /b は各 build の target/backend-package
key=$(jq -r .key /a/backends/manifest.json)
rm /test/app/backends/libggml-vulkan.so
jq 'del(.modules[] | select(.backend == "vulkan"))' /a/backends/manifest.json > /test/base.json
cp /test/base.json /test/app/backends/manifest.json
GGML_VK_VISIBLE_DEVICES=0 /test/app/cayenslated --check-engine gpu      # CPU だけ
scripts/backends/select.sh "$key" /b/backends vulkan                    # 受理。C の backends は拒否
cp /b/backends/libggml-vulkan.so /test/app/backends/
jq --slurpfile b /b/backends/manifest.json '.modules += [$b[0].modules[] | select(.backend == "vulkan")]' \
  /test/base.json > /test/app/backends/manifest.json
LD_DEBUG=libs GGML_VK_VISIBLE_DEVICES=0 /test/app/cayenslated --check-engine gpu  # "calling init:" が読込元
```

### 互換条件と package の識別情報

- **互換条件**は通常版の `CAYENCHAT_BACKEND_KEY` 全体の完全一致だけ。構成は変えない。`vulkan=` を含むので、CUDA/ROCm の追加 build も `libvulkan-dev` と `glslc` を入れて同じ値を probe する（Vulkan module を作る必要はない）。
- **package の識別情報**（backend、SDK と版、対象 GPU architecture、必要な runtime、source commit、build run）は key に入れず、追加 manifest の `package` に書く。
- `build-key.sh` は**すべての `GGML_*` 環境変数**を key に入れる。追加 build だけの指定を `GGML_*` で渡すと通常版と一致しなくなる。対象 GPU は `CMAKE_CUDA_ARCHITECTURES` / `CMAKE_HIP_ARCHITECTURES`（固定版の `build.rs` は `CMAKE_*` も CMake に渡し、key には入らない）で指定する。`CMAKE_*` は ABI を変えうるので、追加 build は対象 GPU の指定と、module の依存のしかた（RPATH、CUDA runtime の link 方法）の指定以外を足さない。binding の `cuda` / `rocm` feature が `ggml-base` を変えないことは、固定版の `ggml` の CMake を読んだ範囲の判断で、SDK を使った確認は #2111 / #2112 で行う。

### ディレクトリと manifest

通常版の `backends/`（manifest、CPU、Vulkan）は書き換えない。追加分は backend ごとの directory に置き、`libllama`・`libggml`・`libggml-base`・CPU module は重複して持たない。

```
/usr/lib/cayenslate/
  libllama.so.1 libggml.so.1 libggml-base.so.1   # 通常版
  backends/                                      # 通常版
    manifest.json libggml-cpu-*.so libggml-vulkan.so LICENSE-llama.cpp-MIT.txt
  backends.d/cuda/                               # 追加 package（例: cayenslate-cuda）
    manifest.json libggml-cuda.so LICENSE-llama.cpp-MIT.txt
  backends.d/hip/                                # 追加 package（例: cayenslate-rocm）
    manifest.json libggml-hip.so LICENSE-llama.cpp-MIT.txt
```

追加と削除は自分の directory だけで済む。`.deb` は `cayenslate` に版を固定せず依存させ、通常版の更新を妨げない（古い追加分は key の不一致で使われない）。Windows の配置と依存 DLL の探索は「CUDA 追加 module（#2113、Windows x64）」。

```json
{"schema": 1,
 "key": "schema=1;llama_cpp_rs=…;llama_cpp=…;target=x86_64-unknown-linux-gnu;image=…;cxx=13.3.0;profile=dist;build=binding-dynamic-backends;ggml_flags=…;vulkan=…",
 "package": {"backend": "cuda", "sdk": "cuda-<version>", "gpu_arch": "<CMAKE_CUDA_ARCHITECTURES>",
             "runtime": ["<必要な SONAME>"], "source": "<commit>", "build": "<run URL>"},
 "verification": "build-only",
 "notices": ["LICENSE-llama.cpp-MIT.txt"],
 "modules": [{"backend": "cuda", "path": "libggml-cuda.so", "sha256": "<64 hex>"}]}
```

読込側（#2110 で実装。`backends.rs` の `verify_addons`、D121）:

- 追加 manifest は通常版の manifest と**結合せず**、それぞれを本体の key と照合する。結合すると追加分の不一致で CPU まで使えなくなる。不一致・破損・欠落は、その追加 directory だけを無視する。
- 見る directory は本体が知っている backend 名（`cuda`、`hip`）に限り、走査しない。`backends.d` と `backends.d/<名前>` がリンクなら使わない。
- 追加 manifest に書けるのは、その backend 自身の module（`libggml-<名前>.so` / `ggml-<名前>.dll`）だけ。CPU や別の backend、別のファイル名があれば追加分全体を使わない。通常版の manifest が同じ backend を持つ場合も追加しない。
- 追加分を探すのは、インストール先の既定の配置を使うときだけ。`set_backend_directory` で指定した directory は、その中だけを信頼し、隣の `backends.d` は読まない。
- 追加分は、登録する前にモジュールの `ggml_backend_init` を呼んで backend 名を確かめる。呼ぶ順序と検査は ggml の読込と同じにする（`ggml_backend_score` が 0 なら初期化しない。`api_version` が違えば registry の関数を呼ばない）。名前が `CUDA`（`cuda`）/ `ROCm`（`hip`）のものだけを `ggml_backend_load` に渡す（別名にコピーした Vulkan などの二重登録を防ぐ）。登録してから解除する方式は使わない。解除すると、並行してデバイスを列挙する処理が件数の減少で異常終了するため。
- 追加分を照合して読み込むのは、GPU を使う翻訳が最初に要求されたときだけ。CPU の翻訳では読まない。
- `CUDA` / `ROCm` の device があれば、翻訳はその device だけを使う。同じカードは Vulkan の device としても現れ、両方を渡すと llama.cpp が同じカードに model を分割するため（llama.cpp が重複を除くのは device を自分で選ぶ場合だけ）。このため、別 vendor のもう 1 枚の GPU は使わない。専用 device が内蔵 GPU でも同じ。専用 device で model の読込や context の作成に失敗した場合は、Vulkan ではなく CPU で翻訳する（D120 の既存処理）。
- 除外した理由（key の不一致、checksum の不一致、`dlopen` の失敗、device がない）と、GPU で使う device は、`cayenslated` が stderr に出す。`cayenslated --check-engine gpu` で確認する。client が起動した daemon の stderr は捨てられる。
- 本体は `package` を読まない。`select.sh KEY DIR cuda|hip` は追加一式（CPU module なし、その backend の module だけ。ファイル名は key の `target` に合う `.so` か `.dll` の一方）を照合する。
- Windows の DLL 探索は変えていない。追加 directory は探索先に入らないので、module と同じ場所に置いた依存 DLL は見つからない（依存 DLL の置き場所は「CUDA 追加 module（#2113、Windows x64）」）。

### build から読込までの受け渡し

1. 通常版の build が `build-key.sh` で key を作り、本体に埋め込み、package の `backends/manifest.json` にも書く。公開済み package の manifest が、そのまま通常版の build 情報になる。
2. 追加 build は同じ commit を checkout し、対象の通常版 package から key を**要求値**として読む。自分の環境で `build-key.sh` を実行し、一致しなければ成果物を作らず失敗する。読んだ key を転記して manifest に書かない。
3. 一致したら同じ binding の build で module を作り、SHA-256 と追加 manifest を作る。
4. 読込時に本体が埋め込み key と manifest の key、各 SHA-256 を照合する。

### 追加 package を公開する前に要る変更

通常版の Linux x86_64 job と追加 build を、**同じ固定した toolchain image**（apt の package まで固定し、digest で指定して保存する）の中で実行し、`ImageOS` / `ImageVersion` にその digest を明示して渡す（コンテナー内で未設定だと `image=unknown-unknown` になる）。key の構成と比較方法は変わらず、通常版の作り直しは次の版の build からになる。image の保存先はメンテナーが決める。apt まで固定した image を作り直して同じ key になることと、hosted runner 上のコンテナー build は確かめていない。

通常版を変えない代案は、通常版と同じ workflow run で追加分も作り、key が違えば失敗させること。rollout 中は job ごとに image が違うことがあり、公開済みの版に後から追加分を作れないので、第一案にしない。

## ROCm/HIP 追加 module（#2111、Linux x86_64）

手動でだけ作る。通常の CI と package は ROCm を導入しない。**GPU では一度も動かしていない（`build-only`）。**

### 組み合わせと条件

- ROCm 7.2.4（AMD の apt repository、Ubuntu 24.04。`scripts/backends/rocm-version.txt` と `install-rocm.sh`。repository の鍵は SHA-256 を固定）。HIP 7.2.53211、AMD clang 22（rocm-llvm）、rocBLAS 5.2.0、hipBLAS 3.2.0。
- 固定版の llama.cpp（`1579b025`）の `ggml/src/ggml-hip/CMakeLists.txt` は HIP 6.3 以上、`hip`・`hipblas`・`rocblas` を求める。HIP の compiler は `hipconfig` が指す ROCm の clang で、host の C/C++ compiler は通常版と同じ。
- build は通常版と同じ binding の `cargo build` に、環境変数 `GGML_HIP=ON`、`CMAKE_HIP_ARCHITECTURES`（固定版では `GPU_TARGETS` もこれに写される）、`CMAKE_HIP_FLAGS=-fno-rtlib-add-rpath` を足す（binding の `rocm` feature がするのは `GGML_HIP=ON` だけ）。最後の指定がないと module の RUNPATH が空の要素（カレントディレクトリ）と build 機の ROCm になる。どれも key には入らない（key は通常版の構成を表す）。
- 対象 gfx は AMD が ROCm 7.2.4 で正式に対応する次の 9 種。`HIP_GPU_TARGETS`（workflow の `gpu_targets`）で変えられる。

| gfx | 正式対応の GPU（[system requirements](https://rocm.docs.amd.com/projects/install-on-linux/en/docs-7.2.4/reference/system-requirements.html)） |
|---|---|
| gfx908 | Instinct MI100 |
| gfx90a | Instinct MI210、MI250、MI250X |
| gfx942 | Instinct MI300A、MI300X、MI325X |
| gfx950 | Instinct MI350X、MI355X |
| gfx1030 | Radeon PRO W6800、V620 |
| gfx1100 | Radeon RX 7900 XTX / XT / GRE、PRO W7900、W7800 |
| gfx1101 | Radeon RX 7800 XT、7700 XT、7700、PRO W7700、V710 |
| gfx1200 | Radeon RX 9060 系 |
| gfx1201 | Radeon RX 9070 系 |

- **内蔵 GPU（Radeon 780M の gfx1103、gfx1150 / 1151 など）は含めない。** ROCm 7.2.4 の対応表にない。Vulkan で動くことは HIP の対応を意味しない。
- 利用者の環境に要るもの: ROCm 7.2 系の runtime（`libamdhip64.so.7`、`librocblas.so.5`、`libhipblas.so.3` と、それが要る rocSOLVER 等）、amdgpu driver（[対応表](https://rocm.docs.amd.com/projects/install-on-linux/en/docs-7.2.4/reference/user-kernel-space-compat-matrix.html)では 30.10 以降の系列と 6.4.x）。module に RPATH/RUNPATH はないので、AMD の[導入後の手順](https://rocm.docs.amd.com/projects/install-on-linux/en/docs-7.2.4/install/post-install.html)どおり `/opt/rocm/lib` を loader の設定（`/etc/ld.so.conf.d/`）に入れる。満たさなければ追加分だけが使われない。

### 同梱するものと再配布条件

set は `backends.d/hip/` の `libggml-hip.so`、`manifest.json`、license 文書だけ。ROCm の library・SDK・driver、model、CPU / Vulkan module、`ggml-base` は入れない（`check-addon.sh` が manifest にないファイルを拒否する）。module に取り込まれるコードの license を、build に使った ROCm の `share/doc` から同梱し、1 つでも見つからなければ失敗する（[ROCm の license 一覧](https://rocm.docs.amd.com/en/docs-7.2.4/about/license.html)）。

| 取り込まれるもの | license | 同梱する文書 |
|---|---|---|
| HIP の header | MIT | `LICENSE-HIP.txt` |
| ROCm-Device-Libs（GPU code に link される） | University of Illinois/NCSA | `LICENSE-ROCm-Device-Libs.txt` |
| rocBLAS / hipBLAS の header | MIT | `LICENSE-rocBLAS.txt`、`LICENSE-hipBLAS.txt` |
| LLVM の header と compiler の support code | Apache-2.0 WITH LLVM-exception | `LICENSE-LLVM.txt` |
| llama.cpp / ggml | MIT | `LICENSE-llama.cpp-MIT.txt` |

公開前の再配布条件の最終判断はメンテナーが行う。

### 手順

- `scripts/backends/addon-build.sh hip REGULAR_DIR OUT_DIR`（CUDA と共通）。`REGULAR_DIR` は対象の通常版 `.deb` の `usr/lib/cayenslate`。通常版の manifest の key を要求値として、自分で計算した key が違えば build せず失敗する。build 後に `check-module.sh hip`（依存が system の C/C++ runtime、HIP / rocBLAS / hipBLAS、通常版の `ggml-base` だけ、RPATH なし、未解決 symbol なし、code のある gfx が指定と一致）と `check-addon.sh`（key、SHA-256、ファイルの過不足）を通し、`hip.tar.gz`、SHA-256、`report.txt` を出す。
- cargo は `CMAKE_HIP_ARCHITECTURES` 等の変更では binding の build script を再実行しないので、`addon-build.sh` は ROCm の版、対象 gfx、`CMAKE_HIP_FLAGS` ごとの出力先（`$CARGO_TARGET_DIR/hip-<hash>`）で build する。同じ指定の再実行だけが cache を使う。
- 手動 workflow は `gpu-modules.yml` の `backend: rocm`。`regular_release`（既定 `cayenslate-beta`）が指す commit の source を、その release の `.deb` に合わせて build し、Actions の artifact にする。既定の試行（`publish: false`）では Release を作らず更新もしない。hosted runner の image が通常版の build から更新されていれば key が合わず、ROCm を入れる前に失敗する（上の「追加 package を公開する前に要る変更」が残っている）。
- `.deb` 化と公開手順は下の「追加 package の公開手順」。

### 実ビルドの結果

`ubuntu:24.04` のコンテナー（g++ 13.3.0、CMake 3.28.3、`libvulkan-dev` 1.3.275.0、glslc 2023.8、llama-cpp-rs `8540b18e`、llama.cpp `1579b025`、profile `release`、12 論理 CPU）。通常版相当（A）と追加 build（B、ROCm を足した image、別の clone・path・`CARGO_HOME`・`target`）の key は全体が一致した。

| 項目 | 結果 |
|---|---|
| 所要時間（`hip-build.sh` 全体、cargo の依存を含む clean build） | 1895 秒（約 32 分） |
| `libggml-hip.so`（9 gfx） | 703,705,648 bytes |
| `hip.tar.gz` | 130,777,108 bytes |
| 依存（NEEDED） | `libggml-base.so.1`、`libamdhip64.so.7`、`librocblas.so.5`、`libhipblas.so.3`、`libstdc++`、`libgcc_s`、`libm`、`libc`、`ld-linux` |
| RPATH / RUNPATH、`ldd -r` | なし、未解決 symbol なし |
| code のある gfx | 指定した 9 種と一致 |
| A と B の `libggml-base` の定義 symbol | 一致（731 個） |
| #2110 の読込側の本体、ROCm あり（GPU なし） | `--check-engine gpu` で module を読み込み、`found no device` で CPU。CPU 指定では読み込まない |
| 同、ROCm なし | `libhipblas.so.3` がなく追加分だけを拒否し、CPU |

手動 workflow でも、公開中の `cayenslate-beta`（`99abdb73`、image `ubuntu24-20261129.29.1`）を対象に key が一致し、build と検査を通った（[実行結果](https://github.com/koshian/cayenchat/actions/runs/52901703713)、2026-12-31）。`hip-build.sh` は 2805 秒（約 47 分）、`libggml-hip.so` は 703,700,600 bytes、`hip.tar.gz` は 130,781,969 bytes、依存と対象 gfx は上の表と同じ。

再現は repository の root で行う。`REGULAR` は対象の通常版 `.deb` を `dpkg-deb -x` した `usr/lib/cayenslate`、image は通常版の build と同じもの（`ImageOS` / `ImageVersion` も同じ値を渡す）。

```sh
sudo apt-get install -y libvulkan-dev glslc spirv-headers
scripts/backends/addon-build.sh hip --check-key "$REGULAR"
sudo scripts/backends/install-rocm.sh
scripts/backends/addon-build.sh hip "$REGULAR" target/tmp/hip
```

## CUDA 追加 module（#2112、Linux x86_64）

手動でだけ作る。通常の CI と package は CUDA を導入しない。**GPU では一度も動かしていない（`build-only`）。**

### 組み合わせと条件

- CUDA Toolkit 13.0（nvcc 13.0.88、CUDA runtime 13.0.96、cuBLAS 13.1.1.3、NVML header 13.0.87）。NVIDIA の apt repository（Ubuntu 24.04）から `scripts/backends/cuda-packages.txt` の版だけを `install-cuda.sh` が導入する（repository を設定する `cuda-keyring` は SHA-256 を固定）。13 系の最初の系列を選んだのは、必要なドライバーが 13 系で最も低いため。
- host compiler は通常版と同じ g++ 13.3.0（[13.0 の導入手順](https://docs.nvidia.com/cuda/archive/13.0.0/cuda-installation-guide-linux/index.html)は x86_64 の GCC 6〜15 に対応）。
- build は通常版と同じ binding の `cargo build` に、環境変数 `GGML_CUDA=ON`、`GGML_CUDA_NCCL=OFF`（binding の `cuda` feature と同じ）、`CMAKE_CUDA_ARCHITECTURES`、`CMAKE_CUDA_RUNTIME_LIBRARY=Shared`（CUDA runtime を動的 link だけにする）、`CMAKE_SKIP_RPATH=ON`（module に build 機の CUDA の path を残さない）を足す。どれも key には入らない。
- 対象は `75-real;80-real;86-real;89-real;90;120a-real`。`CUDA_GPU_TARGETS`（workflow の `gpu_targets`）で変えられる。

| 指定 | 主な対象 |
|---|---|
| 75-real | GeForce RTX 20 / GTX 16、T4 |
| 80-real | A100、A30 |
| 86-real | GeForce RTX 30、A2、A10、A40（87、89 でも動く） |
| 89-real | GeForce RTX 40、L4、L40 |
| 90（機械語と PTX） | H100、H200。PTX は 90 より新しい GPU（100、103 など）で driver が初回に compile する |
| 120a-real | GeForce RTX 50、RTX PRO Blackwell |

- **Maxwell、Pascal、Volta（GTX 10 系、V100 など）は含めない。** CUDA 13.0 が対応を削除した（[release notes](https://docs.nvidia.com/cuda/archive/13.0.0/cuda-toolkit-release-notes/index.html)）。これらは Vulkan を使う。
- 利用者の環境に要るもの: NVIDIA driver 580.65.06 以降（13.0 の[release notes](https://docs.nvidia.com/cuda/archive/13.0.0/cuda-toolkit-release-notes/index.html)）と、CUDA 13 の `libcudart.so.13`、`libcublas.so.13`、`libcublasLt.so.13`（`libcuda.so.1` は driver が持つ。`ggml-cuda` は driver の `libnvidia-ml.so.1` も実行時に `dlopen` し、なくても動く）。module に RPATH/RUNPATH はないので、CUDA の library が loader の設定にあること（NVIDIA の package は `/etc/ld.so.conf.d/` に登録する）。満たさなければ追加分だけが使われない。

### 同梱するものと再配布条件

set は `backends.d/cuda/` の `libggml-cuda.so`、`manifest.json`、license 文書だけ。CUDA の library・SDK・driver、model、CPU / Vulkan module、`ggml-base` は入れない（`check-addon.sh` が manifest にないファイルを拒否する）。`libcudart`、`libcublas`、`libcublasLt` は [EULA](https://docs.nvidia.com/cuda/eula/index.html) の Attachment A で再配布できるが、同梱しない（利用者が導入する）。

| 取り込まれるもの | 条件 | 同梱する文書 |
|---|---|---|
| CUDA の header（crt 等）、nvcc が生成して足すコード | CUDA Toolkit EULA | `LICENSE-CUDA-EULA.txt`（build に使った `cuda-cudart` の copyright） |
| CUB（`ggml-cuda` が kernel を compile する）と CCCL の header | BSD-3-Clause、Apache-2.0 WITH LLVM-exception 等 | `LICENSE-CCCL.txt`（`scripts/backends/CCCL-LICENSE.txt`。CCCL v3.0.1 の `LICENSE` の写しで、CUDA の package には含まれない） |
| llama.cpp / ggml | MIT | `LICENSE-llama.cpp-MIT.txt` |

公開前の再配布条件の最終判断はメンテナーが行う。

### 手順

- `scripts/backends/addon-build.sh cuda REGULAR_DIR OUT_DIR`。key の照合、SDK と指定ごとの出力先（`$CARGO_TARGET_DIR/cuda-<hash>`）、収集は ROCm/HIP と同じ。build 後に `check-module.sh cuda`（依存が system の C/C++ runtime、CUDA runtime / cuBLAS / cuBLASLt / driver、通常版の `ggml-base` だけ、RPATH なし、未解決 symbol なし（driver の symbol は SDK の stub で解決）、`cuobjdump` が示す機械語と PTX の対象が指定と一致）と `check-addon.sh` を通し、`cuda.tar.gz`、SHA-256、`report.txt` を出す。
- 手動 workflow は `gpu-modules.yml` の `backend: cuda`。扱いは `rocm` と同じ。`.deb` 化と公開手順は下の「追加 package の公開手順」。

### 実ビルドの結果

`ubuntu:24.04` のコンテナー（g++ 13.3.0、CMake 3.28.3、`libvulkan-dev` 1.3.275.0、glslc 2023.8、llama-cpp-rs `8540b18e`、llama.cpp `1579b025`、profile `release`、12 論理 CPU、`CARGO_BUILD_JOBS=8`）。通常版相当（A）と追加 build（B、CUDA を足した image、別の clone・path・`CARGO_HOME`・`target`）の key は全体が一致した。

| 項目 | 結果 |
|---|---|
| 所要時間（`addon-build.sh cuda` 全体） | 2453 秒（約 41 分）。Rust の依存と一部の object は直前の失敗した build のものを再利用 |
| `libggml-cuda.so` | 206,667,824 bytes |
| `cuda.tar.gz` | 172,621,542 bytes |
| 依存（NEEDED） | `libggml-base.so.1`、`libcudart.so.13`、`libcublas.so.13`、`libcublasLt.so.13`、`libcuda.so.1`、`libstdc++`、`libgcc_s`、`libm`、`libc`、`ld-linux` |
| RPATH / RUNPATH、`ldd -r`（driver は stub） | なし、未解決 symbol なし |
| 機械語 / PTX の対象 | `sm_75`・`80`・`86`・`89`・`90`・`120a` / `sm_90`（指定と一致） |
| A と B の `libggml-base` の定義 symbol | 一致（731 個） |
| 本体（#2110 の読込側）、CUDA runtime あり・driver なし | `libcuda.so.1` がなく追加分だけを拒否し、CPU |
| 同、SDK の stub を driver の代わりに置く（GPU なし） | module を読み込み、`found no device` で CPU |
| 同、CUDA なし | `libcudart.so.13` がなく追加分だけを拒否し、CPU |
| 同、CPU 指定（上の 3 つとも） | 追加分を読み込まない |

再現は repository の root で行う。`REGULAR` は対象の通常版 `.deb` を `dpkg-deb -x` した `usr/lib/cayenslate`、image は通常版の build と同じもの（`ImageOS` / `ImageVersion` も同じ値を渡す）。

```sh
sudo apt-get install -y libvulkan-dev glslc spirv-headers
scripts/backends/addon-build.sh cuda --check-key "$REGULAR"
sudo scripts/backends/install-cuda.sh
scripts/backends/addon-build.sh cuda "$REGULAR" target/tmp/cuda
```

## 追加 package の公開手順（#2114）

### 本体のリリースページへの追加（#2108）

本体の公開後に限り、`cayenslate-release.yml`（正式版・RC）と `cayenslate-beta.yml` が `gpu-modules.yml` を呼ぶ。通常の PR・Test Build・公開しないリハーサルには追加しない。ベンダーごとに独立して実行し、失敗しても公開済みの本体や他方の追加分を取り消さない。Windows の専用モジュールは未配布。

- 正式版・RC では両方を毎回作る。本体と同じタグ・コミットを確認し、同じページに `-linux-x86_64-{cuda,rocm}.deb` と各 `.sha256` を追加する。マニフェストとライセンス表示は各 deb 内にある。本体の添付物やタグは上書きしない。
- ベータ更新では、このリポジトリの既存の `cayenslate-beta` にあるファイルを信頼元とする。GitHub API の digest、照合ファイル、パッケージ名・アーキテクチャ、新本体の完全キー、`check-addon.sh` による収録物検査を通った分は元のビルド情報のまま残す。単体のマニフェストは出所の証明には使わない。欠落・破損・不一致で残せない分を本体更新時に取り除き、該当するものだけ再作成する。
- 新規に作る分は通常版の公開後にその実物を取得し、ビルドと添付時に対象コミットを照合する。ドライバーと実機での翻訳確認は別途必要。自動添付では独立タグを作らない。

### 手動の独立配布

利用者向けの案内は `CAYENSLATE_GPU_ADDONS.ja.md` / `CAYENSLATE_GPU_ADDONS.md`。各 release の本文は、その一式の事実（対象の本体と `.deb` の SHA-256、完全キー、ソース commit、ビルド run、SDK、対象 GPU、必要な runtime、実機未確認）の表に、この 2 文書を続けたもの。自動ダウンローダーはない。

- **配布形式**は `.deb`（`cayenslate-rocm`、`cayenslate-cuda`）。中身は `usr/lib/cayenslate/backends.d/<backend>/` の一式だけで、`Depends: cayenslate`（版は指定しない）。版は `<本体の版>+addon<run 番号>`。
- **release** はプレリリース（Latest にしない）で、tag は `cayenslate-addon-<rocm|cuda>-<対象の tag から cayenslate- を除いた名前>-<run 番号>`。`v*`、`cayenslate-v*`、`cayenslate-beta`、`beta`、`gpu-modules-*` と重ならない。添付物は `.deb`、`manifest.json`、ライセンス表示、`SHA256SUMS`。
- **試行と公開**: `gpu-modules.yml` を `backend: rocm`（または `cuda`）、`regular_release: <tag>` で手動実行する。既定の `publish: false` では何も公開せず、job summary に tag・タイトル・添付物・本文を出し、添付物と本文を artifact にする。確認したら master から `publish: true` で実行する（別の run なので build し直し、版と tag の番号は変わる）。書き込み権限を持つのは、build をしない `publish-addon` job だけ。
- **対象の確認**: 追加分を読まない版の本体（source に `backends.d` の読込がない）は、SDK を入れる前に拒否する。#2110 より前の `cayenslate-beta`（`99abdb73`）は対象にできない。runner の image が対象の本体の build から変わっていても key が合わず失敗するので、本体（beta または版）を出したら image が更新される前に実行する（上の「追加 package を公開する前に要る変更」の image 固定は未実施。下の手順は key が一致した一式しか作らないので誤った組み合わせは公開されないが、後から作れるとは限らない）。
- **本体との対応**（`regular-release.sh`）: 完全キーは製品の source commit を含まないので、通常版の tag が指す commit を別に照合する。`cayenslate-v*` は注釈付き tag、rolling の `cayenslate-beta` は tag と release の target が一致していること（`publish-beta.sh` は target、添付物、tag の順に更新するので、ずれは更新中）。commit は master にあること。この commit を build 前に確定して checkout し、本体の `.deb` を取得するときは取得後にもう一度照合する。
- **公開する release は公開 job が作る**（`addon-publish.sh`）: build job の artifact は build した source を実行した job のものなので、そこから受け取るのは一式（`<backend>.tar.gz`）だけ。展開する前に、build が作った `<backend>.tar.gz.sha256` で破損を確かめる（欠落と不一致は拒否。出所の確認ではない）。公開 job は通常版の `.deb` を自分で取得し、試行と同じ `addon-release.sh` で `.deb`、control、添付物、`SHA256SUMS`、tag、本文を作る。作る前に `check-addon.sh`（一式の key が取得した本体の key と完全一致、一覧外・欠落・checksum 不一致がない）と、一式の `source` が通常版の commit であることを確かめる。artifact 側で作った package は公開しないので、項目ごとに検査し直さない。
- **出所の確認**: 一式の manifest の `build` がこの run で、`source` が公開時点の通常版の commit であること。**破損の検出**: 一式の checksum。release の `SHA256SUMS` は利用者にとって破損の検出だけである。
- 同じ tag の release があれば上書きせず失敗する。公開し直すときは新しい run（新しい番号）にする。
- 正式対応は、実機で確かめてから release の本文と案内の「実機確認」を書き換える。script は `build-only` の一式しか扱わない。
- 公開できるのは Linux x86_64 だけ。Windows の CUDA 追加 module（下）は artifact を作るだけで、`publish` を指定すると失敗する。

## ROCm/HIP 追加 module（#2113、Windows x64）: 提供しない

**2026-12-31 の時点では成立を確かめられず、build を足さない。** CUDA の Windows 版と Linux の公開はこれを待たない。ビルドは試していない（下は公式資料と固定版の source を読んだ結果）。

| 阻害条件 | 根拠 |
|---|---|
| 固定版の Windows の HIP build は、C/C++ 全体を AMD の clang にする前提 | `ggml/src/ggml-hip/CMakeLists.txt` は Windows では CMake の HIP 言語を使わず、`.cu` を CXX compiler で compile する。llama.cpp の `release.yml`（`windows-rocm`）も `CMAKE_C_COMPILER` / `CMAKE_CXX_COMPILER` を ROCm の clang にする。通常版は MSVC で、key の `cxx=` は MSVC の版を表す。binding の build を clang に替えると、key が一致しても同じ toolchain ではない |
| 利用者の runtime の版をそろえられない | llama.cpp は `amdhip64_7.dll`、`rocm_kpack.dll`、`amd_comgr.dll` を同梱する。Adrenalin driver が System32 に置く版の違う DLL を避けるため（[llama.cpp #26929](https://github.com/ggml-org/llama.cpp/issues/26929)）。本体の探索制限は `PATH` を見ないので、`rocblas.dll` / `hipblas.dll` と rocBLAS の kernel file の置き場所も別に要る |
| 再配布条件と固定できる入手先が未確認 | HIP SDK の installer は license への同意が先で、固定 URL が公式の資料にない。runtime DLL の再配布条件は読めた公式資料になかった（[HIP SDK の download page](https://www.amd.com/en/developer/resources/rocm-hub/hip-sdk.html) は接続できなかった）。llama.cpp が使う [ROCm の wheel](https://stable.repo.amd.com/rocm/whl-next/) の条件も未確認 |

参考: [HIP SDK for Windows の system requirements](https://rocm.docs.amd.com/projects/install-on-windows/en/latest/reference/system-requirements.html)（7.2.0 の資料）が対応とする GPU は Radeon RX 7000 / 9000、Radeon PRO W7700〜W7900、R9700、Ryzen AI 300 / 400 / Max の内蔵 GPU、OS は Windows 11 22H2。対象外の AMD GPU は Vulkan を使う。AMD の追加分は配らないので、導入・削除するものはなく、SDK の有無で通常版の動作は変わらない。実機では何も確かめていない。

再確認の方法: (1) 固定版の llama.cpp で CMake の HIP 言語が Windows に対応するか、MSVC で build した本体に clang で build した `ggml-hip.dll` を足せることを AMD の実機で確かめる。後者は key に module の compiler を持たない今の形式の扱いをメンテナーが決める。(2) 使う SDK の版と固定 URL、runtime DLL の再配布条件を AMD の license で確認する。(3) 揃ったら `addon-build.sh hip` の Windows の拒否を外し、`verify-windows-addon.ps1` と同じ検査を足す。

## CUDA 追加 module（#2113、Windows x64）

手動でだけ作る。通常の CI、installer、package には CUDA も追加 module も入らない。**GPU でも NVIDIA driver のある端末でも動かしていない（`build-only`）。** Linux の結果は流用せず、条件は下のとおり別に決めた。ARM64 は対象外。

### 組み合わせと条件

- CUDA Toolkit 13.5.1。通常版の Windows x64 package は Visual Studio 2026（MSVC 14.5x）で build され、VS 2026 に対応するのは 13.2 以降（[Windows の導入手順](https://docs.nvidia.com/cuda/cuda-installation-guide-microsoft-windows/index.html)は 13.5 の対応に MSVC 195x を挙げる）。13.2.2 は runner の MSVC 14.52 で `cudafe++` が異常終了した。Linux の 13.0 は使えない。NVIDIA の redist archive のうち `scripts/backends/cuda-windows-packages.txt` のものだけを SHA-256 を照合して `install-cuda-windows.sh` が展開する（system への導入はしない）。
- build は通常版と同じ binding の `cargo build`（Ninja、同じ `GGML_*`）に、Linux と同じ `GGML_CUDA`、`CMAKE_CUDA_*` を足す。key の `vulkan=` は通常版の source の `cayenslate-package.yml` が固定する Vulkan SDK の版を使う（SDK は導入しない）。
- 対象 GPU は Linux の表と同じ。Maxwell、Pascal、Volta は含めない。
- ドライバー: CUDA 13.x の minor version compatibility は driver 580 以降で、13.5 の新機能には R620 以降が要る（[release notes](https://docs.nvidia.com/cuda/cuda-toolkit-release-notes/index.html)）。新しい toolkit の PTX（90 より新しい GPU 向け）は古い driver で compile できないことがある。Windows 版の build 番号での下限は公式の表にない。実機で確かめるまで、580 以降を必要条件として案内し、動作は保証しない。

### 依存 DLL の解決と利用者の事前導入

`modules.rs` の探索制限（`LOAD_LIBRARY_SEARCH_DEFAULT_DIRS`）で DLL を探すのは、実行ファイルの folder、System32、`backends/` だけ。`PATH`、current directory、`backends.d\cuda\` は探さない。このため CUDA Toolkit を導入しただけでは `ggml-cuda.dll` は読み込めない。**利用者は `cublas64_13.dll`、`cublasLt64_13.dll` の 2 つを Cayenslate の folder（`cayenslated.exe` の隣）に置く。** 本体の探索先は変えていない。ドライバーの DLL（`nvcuda.dll` 等）は、module が import せず実行時に名前で読む。Visual C++ 再頒布可能パッケージは通常版と同じく必要。

`cudart64_13.dll` は要らない。Linux と同じく `CMAKE_CUDA_RUNTIME_LIBRARY=Shared` で build しても、13.5 の Windows の `cudart.lib` は import library ではなく runtime を module に組み込み、実行時に `nvcuda.dll` と `nvcudart_hybrid64.dll` を名前で読む（`cudart.lib` の中身と build した module の import で確認した。公式資料の説明は見つからなかった）。後者がどこから読まれるかは driver のある実機でしか確かめられない。

- 入手: 利用者が [CUDA Toolkit 13.5 以降の 13.x](https://developer.nvidia.com/cuda-downloads) を導入し、`bin\x64` から 2 つを copy する。
- 導入先: `cuda.tar.gz` を Cayenslate の folder で展開して `backends.d\cuda\` を作り、2 つの DLL を同じ folder の直下に置く。
- 削除: daemon を止め、`backends.d\cuda\` と 2 つの DLL を消す。通常版の file は変わらない。
- SDK も DLL もないとき、または追加分がないとき: `ggml-cuda.dll` の読込だけが失敗し、通常版は Vulkan / CPU で動く（#2110 の読込側。daemon の確認は下の「実ビルドの結果」、CPU までで、Vulkan が使える端末では未確認）。

2 つの DLL は [EULA](https://docs.nvidia.com/cuda/eula/index.html) の Attachment A（`cublas.dll`、`cublasLt.dll` の版つきの名前）で再配布できるが、同梱しない。同梱すれば利用者の SDK 導入は不要になるので、公開前にメンテナーが判断する。module に組み込まれる `cudart.lib` の code は、Attachment A が名前で挙げる `cudart.dll`、`cudart_static.lib`、`cudadevrt.lib` のどれでもない。この扱いも公開前にメンテナーが確認する。

### 検査

- `addon-build.sh cuda`（Git Bash、x64 の Visual Studio 環境）。`check-module.sh` は `dumpbin -dependents` が示す依存が `ggml-base.dll`、cuBLAS の上の DLL、Visual C++ runtime と Windows だけであること、`cuobjdump` の対象が指定と一致することを確かめる。
- `verify-windows-addon.ps1` は本体と同じ探索制限の process で、CUDA 未導入の runner で読込を試す。cuBLAS の DLL なし、`PATH` にだけある、`backends.d\cuda\` にある、の 3 つは失敗し、実行ファイルの folder にあるときだけ成功することを要求する。同じ script が通常版の `cayenslated.exe` を追加分を入れた folder で起動し、GPU 指定の `--check-engine` が追加分なしと同じ結果になること（cuBLAS の DLL がない場合と、あって driver がない場合）、CPU 指定は追加分を読まないことを要求する。
- 手動 workflow は `gpu-modules.yml` の `backend: cuda`、`platform: windows-x86_64`。Actions の artifact にするだけで公開しない。
- 通常版と同じ runner image でないと key が一致せず、SDK の取得前に失敗する（「追加 package を公開する前に要る変更」と同じ制約。Windows には固定できる container image の手段を用意していない）。
- 追加分を読むのは #2110 を含む版から（2026-12-31 時点の `cayenslate-beta`、`1f69d70` は含む）。

### 実ビルドの結果

GitHub の `windows-latest`（image `win25-vs2026` 20261213.340.1、MSVC 14.52.37025）、通常版は公開中の `cayenslate-beta`（`1f69d70`、`cayenslate-windows-x86_64.zip` の SHA-256 `2377d5137a842ecc7196f8891af3f251c17a0b7181dbbd71ddf540ad9ff5a064`）。key は全体が一致した（[run 52950913771](https://github.com/koshian/cayenchat/actions/runs/52950913771)、既定の全 GPU）。

| 項目 | 結果 |
|---|---|
| 所要時間（`addon-build.sh cuda` 全体） | 7644 秒（約 2 時間 7 分）。workflow の上限は 240 分 |
| `ggml-cuda.dll` | 189,388,288 bytes |
| `cuda.tar.gz` | 172,269,988 bytes |
| 依存（import） | `ggml-base.dll`、`cublas64_13.dll`、`cublasLt64_13.dll`、`kernel32.dll`、`msvcp140.dll`、`vcruntime140.dll`、`vcruntime140_1.dll`、UCRT |
| 機械語 / PTX の対象 | `sm_75`・`80`・`86`・`89`・`90`・`120a` / `sm_90`（指定と一致） |
| cuBLAS の DLL なし / `PATH` だけ / `backends.d\cuda\` にある | `ggml-cuda.dll` は読み込めない（error 126） |
| cuBLAS の DLL が実行ファイルの folder にある | 読み込める |
| 通常版の `--check-engine gpu`、追加分なし（GPU も Vulkan driver もない runner） | exit 0。同梱の Vulkan は拒否され、CPU だけ |
| 同、追加分あり・cuBLAS の DLL なし | 追加分だけを拒否（`LoadLibraryExW failed`）し、他は追加分なしと同じ |
| 同、追加分あり・cuBLAS の DLL あり・NVIDIA driver なし | module は読み込めて `found no device`、他は追加分なしと同じ |
| CPU 指定の `--check-engine` | 追加分を読み込まない |

DLL の読込（error 126 を含む 2 行）と daemon の確認（下 4 行）は対象 GPU を `90` に絞った build（[run 52975907309](https://github.com/koshian/cayenchat/actions/runs/52975907309)）。GPU のある端末、Vulkan が使える端末への追加、model を使う翻訳は確かめていない。
