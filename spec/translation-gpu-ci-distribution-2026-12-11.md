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

manifest を検証してから module をロードする部分は、`cayenchat-translate` の opt-in の動的構成（Cargo feature ではなく `RUSTFLAGS="--cfg cayenchat_dynamic_backends"`。`--all-features` では有効にならない）として実装済み（`backends.rs`、`modules.rs`、D121）。manifest は `manifest.json`（`schema`、`key`、`modules[{backend, path, sha256}]`、`path` は信頼ディレクトリ直下のファイル名）で、信頼ディレクトリは実行ファイルの隣の `backends`（Linux で実行ファイルが `bin` という名前のディレクトリにあるときは `../lib/cayenchat/backends`、#1481。macOS の app bundle では `Contents/Resources/backends`、#1480）。key は build 時の環境変数 `CAYENCHAT_BACKEND_KEY` で、packaging（#1469）が互換性に効く全項目（llama.cpp rev、target ABI、CMake 設定、profile）を記録して渡す。未設定なら module は一切信頼しない。CPU の登録と CPU device の存在を確認した後、GPU を使う翻訳が最初に要求されたときに GPU module を 1 つずつロードし、GPU の不一致・失敗は飛ばして CPU で継続する。CPU で翻訳するだけのプロセスは GPU module をロードしない（#2065。ドライバーが落ちても CPU に切り替えれば翻訳できる）。

通常の `llama` build は従来どおり静的リンクで、CPU は常に使える。動的構成では CPU も module のため、manifest が欠落・不一致、または CPU module が検証・登録できないときは何もロードせず、ローカル engine は `Error::Engine` を返す（外部サーバー backend は影響を受けない）。固定版 binding の `build.rs` は共有ライブラリの build で `OUT_DIR` の深さから target ディレクトリを決めるため Cargo 1.100 の新しい配置では失敗する。#1469 は cfg を有効にする際に、この配置でも通る build 構成を用意する。

## 実装状況（#1469）

- **通常 workflow**: `beta-release.yml`、`test-build.yml`、`release.yml` と `package.yml` に GPU SDK の導入も GPU module の build もない。`scripts/backends/test.sh`（CI の最初の job）がこれらに GPU backend、SDK、`gpu-modules` の語がないことを確かめる。
- **Linux x86_64 の通常 package は動的構成**（`package.yml`）。`RUSTFLAGS` で `cfg(cayenchat_dynamic_backends)` を有効にし、`scripts/backends/package-key.sh` の key（llama-cpp-rs の rev、llama.cpp の commit、target、runner image、C++ compiler の版、profile、GGML_* の指定）を `CAYENCHAT_BACKEND_KEY` として本体に渡す。build の JSON 出力から `llama-cpp-sys-2` の `out_dir` を取り（Cargo の出力階層に依存しない）、`scripts/backends/collect.sh` が同じ build の `libllama`/`libggml`/`libggml-base`（soname の実ファイル）と CPU module の全 variant を、manifest・SHA-256・llama.cpp の MIT notice 付きの `backends` にする。variant のどれか(一覧は `scripts/backends/linux-x86_64-cpu-variants.txt`)かライブラリが欠ければ package を作らない(#1486)。llama.cpp の更新で variant が変われば一覧も直す。deb は `/usr/bin/cayenchat`、`/usr/lib/cayenchat/lib*.so.1`、`/usr/lib/cayenchat/backends/` に置き（FHS と Debian の慣習に合わせ、`/usr/bin` にサブディレクトリを作らない、#1481）、本体は DT_RPATH `$ORIGIN/../lib/cayenchat` を持つ（RUNPATH はライブラリへ継承されず、`libllama` が `libggml` を探せないため RPATH にする）。
- **Cargo 1.100 の配置**: binding の build script は `OUT_DIR` から 3 つ上を target ディレクトリとし、その下の `deps` に共有ライブラリを hard link する。1.100 では 3 つ上が `target/<profile>/build` になり `deps` がなく失敗する（再現済み）。`package.yml` は build 前に `target/<profile>/build/deps` を作って回避する。binding の修正（#1437 の選択肢 C）までの暫定であり、1.99 の配置でも無害である。Cargo 1.100 で release build、`collect.sh`、`cargo deb`、展開した deb の `ldd`（`libllama` などが `../lib/cayenchat` から解決）まで通した。展開した deb の本体を Xvfb で起動し、2B モデルの CPU 翻訳ができること（`backends` の zen4 variant が読み込まれる）も確かめた。CI の runner が作った package での確認と、静的構成との速度・メモリ比較は未了である。
- **他の OS の通常 package**: Windows x86_64 は #1479、macOS ARM64（Metal を含む）は #1480（下の節）で扱う。Windows ARM64 は設計どおり静的リンクを維持する。
- **依存関係の解決**: cargo-deb は `dpkg-shlibdeps` に引数を渡せず、`$ORIGIN` の RPATH の先にある package 自身のライブラリを見つけられないと、警告だけで `Depends` が空の deb を作る。`package.yml` は `scripts/backends/shlibdeps/dpkg-shlibdeps` を PATH の先頭に置いて場所を渡し、できた deb の `Depends` に `libc6` と `libxkbcommon0` がなければ失敗する。
- **古い ref の Test Build**: `scripts/backends` がない ref は、従来どおり静的リンクで package する。#1481 より前の ref は module を実行ファイルの隣に探すため、`/usr/bin/backends/` に置く（ref の `crates/ui/Cargo.toml` の配置で判別する）。
- **GPU module との key**: 手動 workflow の module は素の CMake（`cmake-options.txt`）で作るため、通常 package（binding の CMake 設定）とは key が一致せず、現時点では通常 package に読み込まれない。両者の構成を揃える作業は GPU の選択 UI と一緒に扱う。
- **手動 GPU module workflow**: `.github/workflows/gpu-modules.yml`（`workflow_dispatch` のみ）。Linux x86_64 の Vulkan だけを設定してある。CUDA と ROCm は SDK と再配布条件の確認後に足す。runtime DLL と driver は同梱しない。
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
