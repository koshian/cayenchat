# GPU backend の対応条件と再利用コスト（2026-12-11）

Issue #1438（親 #1428 の 2/3）の記録。#1437 の PoC（`spec/translation-dynamic-backends-poc-2026-12-11.md`）を前提に、CPU・Metal・Vulkan・CUDA・ROCm/HIP の OS/arch 別の可否、別ビルドの module との ABI 互換条件、module の探索先と OS ごとの配置の制約、サイズとビルド時間、再配布条件、GPU 実機での検証手順をまとめる。CI と配布の設計は [`translation-gpu-ci-distribution-2026-12-11.md`](translation-gpu-ci-distribution-2026-12-11.md)（#1439）に記録した。本番の workflow・配布物・`crates/` のコードは変えていない。

各項目には根拠を付ける。**実測**はこの環境で動かした結果、**コード読み**は固定版のソースを読んだ結果、**未検証**は実機・SDK がなく確かめていないものである。未測定の値は推測で埋めない。

## 前提

- 固定版: llama-cpp-rs commit `0364f5da1c6a6ee37f507031f116ce4a09b28594`（`llama-cpp-sys-2` 0.1.162、同梱 llama.cpp `8642541b2`、ggml 0.28.0、`GGML_BACKEND_API_VERSION` 3）。
- 測定環境: CayenChat commit `657121825c3314a4cb01124c1b15a4c24e044fb1`、Debian GNU/Linux 13、Linux 6.12.115+deb13.1-amd64、x86_64、AMD Ryzen 7 PRO 8840U / Radeon 780M、12 論理 CPU、RAM 15 GiB、Rust 1.99.1、GCC/G++ 14.2.0、CMake 3.31.6、glibc 2.41。GPU は #1437 と同じ理由で Vulkan から見えず、Vulkan の経路は Mesa の lavapipe（CPU 上のソフトウェア Vulkan）で確かめた。
- 現在の配布物（`.github/workflows/package.yml`）: Linux x86_64（ubuntu-24.04 で build、`.deb`）、Windows x86_64（MSVC、zip）、Windows ARM64（MSVC、zip、`GGML_NATIVE` と CPU probe の事前回答）、macOS arm64（`.app`、ad-hoc 署名）。どれも `translation` feature 付きで、llama.cpp は静的リンク。x86_64 の 2 つは `GGML_AVX` などを `OFF` にした baseline x86-64 の CPU backend 1 つだけを持つ。package.yml はビルドキャッシュを使わず、パッケージを作るたびに llama.cpp をビルドする。FreeBSD 向けの配布物はない。

## OS/arch 別の可否

「可」は固定版のビルド構成上できるという意味で、GPU での動作確認を意味しない。

| OS/arch | CPU（`dynamic-backends` の variant） | Metal | Vulkan | CUDA | ROCm/HIP |
|---|---|---|---|---|---|
| Linux x86_64 | 可。14 variant（実測、#1437） | 対象外 | 可。module の別ビルドとロードを lavapipe で実測。実 GPU は未検証 | 可（コード読み・未検証） | 可（コード読み・未検証） |
| Linux arm64 | 可。8 variant（`armv8.0_1`〜`armv9.2_2`）（コード読み） | 対象外 | 可（未検証） | NVIDIA の arm64 版 Toolkit が要る（未検証） | 対象外とする |
| Windows x86_64（MSVC） | 可。MSVC では 9 variant（`ivybridge`、`piledriver`、`cooperlake`、`zen4`、`sapphirerapids` は作られない）（コード読み） | 対象外 | 可（未検証） | 可（未検証） | HIP SDK for Windows で可能性あり（未検証） |
| Windows ARM64（MSVC） | **固定版では不可**（下記） | 対象外 | 不可の CPU 側に従う | 対象外とする | 対象外 |
| macOS arm64 | 可。3 variant（`apple_m1`、`apple_m2_m3`、`apple_m4`）（コード読み） | 可。本体と同じ cargo ビルドで module になる（コード読み・未検証） | MoltenVK 経由になり、Metal があるため候補にしない | 対象外 | 対象外 |
| FreeBSD x86_64 | **#1377 待ち**。その後は CMake 上 14 variant（コード読み） | 対象外 | ports の Vulkan loader と Mesa 次第（未検証） | 対象外（FreeBSD 用 CUDA がない） | 対象外（ROCm は FreeBSD を対象にしない） |
| FreeBSD arm64 | **不可**（#1377 の後も、variant が FreeBSD ARM を扱わない） | 対象外 | 同上 | 対象外 | 対象外 |

根拠（コード読み）:

- `dynamic-backends` は CMake に `GGML_CPU_ALL_VARIANTS=ON` を必ず渡す（`llama-cpp-sys-2/build.rs`）。ggml の `ggml/src/CMakeLists.txt` は x86 なら OS を問わず variant を作るが、ARM では Linux・Android・Apple だけを扱い、他の OS では `FATAL_ERROR "Unsupported ARM target OS"` で止まる。このため Windows ARM64 と FreeBSD arm64 では、固定版の `dynamic-backends` はビルドできない。回避するには `GGML_CPU_ALL_VARIANTS` を渡さない binding 修正（#1437 の選択肢 C）、または `dynamic-link` に環境変数 `GGML_BACKEND_DL=ON` を足して CPU を 1 つの module にする方法がある。後者は Windows ARM64 の既存の `GGML_NATIVE` 回避（D098、`spec/development.md`）と組み合わせる必要があり、ビルドしていない。
- Metal: Apple では ggml の `GGML_METAL` が既定で ON で、build.rs は watchOS 以外で OFF にしない。`llama-cpp-sys-2` の `metal` feature は中身が空で、`llama-cpp-2` が macOS aarch64 で有効にしても build に影響しない。つまり現在の macOS 配布物にも Metal backend が静的に入っているはずである（engine が全デバイスを外すので使われない。配布物では確かめていない）。`GGML_BACKEND_DL=ON` では `ggml_add_backend_library` が Metal も MODULE にするため、`dynamic-backends` の macOS ビルドでは `<OUT_DIR>/backends/libggml-metal.so` が CPU variant と一緒にできる見込み（Apple でも module の拡張子は `.so`。`ggml-backend-reg.cpp` の `backend_filename_extension`）。Metal は追加 SDK が要らず本体と同じビルドで作れるため、別ビルドで再利用する対象にしなくてよい。macOS 実機でのビルドと動作は未検証。
- CUDA・HIP の module は CUDA Toolkit・ROCm（Windows は HIP SDK）があればどの OS でも CMake 上は作れるが、上の「対象外」は SDK とドライバーがその OS/arch に提供されていないことによる。
- FreeBSD: 固定版の build.rs は `TARGET` が windows・apple・android・linux・emscripten のどれでもないと panic する（`parse_target_os`）。FreeBSD の翻訳ビルドは #1377（上流 PR の取り込み）が前提で、GPU module の話はその後になる。ggml 側は FreeBSD の実行ファイルのパスを `/proc/curproc/file` から得るが、FreeBSD は既定で procfs を mount しないため、失敗すると探索先が `.`（カレントディレクトリ）になる。下の「探索設計」でこの経路を通らないようにする。

## ABI 互換の条件

### 固定版が確かめること

module のロード時に llama.cpp が確かめるのは次の 3 つだけである（コード読み、`ggml-backend-reg.cpp`、`ggml-backend-dl.cpp`）。

1. `dlopen(RTLD_NOW | RTLD_LOCAL)` / `LoadLibraryW` が成功すること。本体の `ggml-base` にない symbol を module が要求すれば、ここで失敗して飛ばされる。
2. `ggml_backend_score()` が 0 でないこと（その CPU・GPU で動くか）。
3. `ggml_backend_init()` が返す構造体の `api_version` が本体の `GGML_BACKEND_API_VERSION`（3）と一致すること。

`api_version` は `ggml-backend-impl.h` の backend の関数表の互換を表すだけである。module と本体の間では、ほかに `ggml.h` の `struct ggml_tensor` のレイアウト（`GGML_MAX_DIMS`、`GGML_MAX_SRC`、`GGML_MAX_OP_PARAMS`、`#ifndef` で上書きできる `GGML_MAX_NAME`）、`enum ggml_op`（固定版で `GGML_OP_COUNT == 102`、`static_assert` は `ggml-base` の中だけ）、`enum ggml_type`、`ggml_cgraph` などをそのまま共有するが、どれも検査されない。共有ライブラリの SONAME も `libggml-base.so.0`（major 0）で、版の互換を表さない。Debian の `libggml0` 0.27.0（trixie-backports）も同じ SONAME `libggml-base.so.0` を持つ（実測、`readelf -d`）。

### 実験: 別版・別ビルドの module を固定版の本体にロードする

Debian trixie-backports の ggml パッケージ（ggml 0.27.0、Debian のビルド、`api_version` は同じ 3）の module を、#1437 の PoC 本体（ggml 0.28.0）にロードした。

| 組み合わせ | 結果 |
|---|---|
| Debian 0.27.0 の CPU module 14 個だけ | `libggml-cpu-zen4.so` がロードされ、デバイス列挙も成功した。翻訳を始めると **`./src/ggml-cpu/ggml-cpu.c:2502: fatal error` で abort（exit 134）** |
| 固定版の CPU module 14 個 + Debian 0.27.0 の `libggml-vulkan.so`、lavapipe | ロード・offload・翻訳とも成功し、`runs on ... Gpu`。ただし結果は「出たな、チェンジログを確認してくれ」で、**同じ入力・同じモデル・greedy の固定版ビルド（Vulkan module でも CPU でも「もう出たよ、チェンジログを確認して。」）と違い、2 回とも同じ違い方をした** |
| 固定版の CPU module 14 個 + 固定版から別 CMake ビルドした `libggml-vulkan.so`、lavapipe | 翻訳成功「もう出たよ、チェンジログを確認して。」（#1437 と同じ） |

どちらの Debian module も llama.cpp の検査を通り、一方はプロセスごと落ち、もう一方はエラーを出さずに違う結果を返した。Vulkan の違いが演算の誤りか、版の違いによる数値差かは切り分けていない。どちらにしても、`api_version` や SONAME では弾けない組み合わせがあることは実測で確かめられた。Debian 自身も GPU module のパッケージを `libggml0 (= 0.27.0-1~bpo13+1)` の完全一致に依存させている（`dpkg -I`）。

### 再利用キーに入れる固定条件

GPU module を本体と別にビルドして再利用する場合、次がすべて一致したときだけ同じ組み合わせとみなす。上の結果から、範囲や「互換な版」は定めず、完全一致とする。

| 条件 | 理由 |
|---|---|
| llama.cpp のソース（llama-cpp-rs commit と、その同梱 llama.cpp submodule の commit） | 上記の共有構造体・enum が検査なしで変わる。llama-cpp-rs の commit が同じなら同梱 llama.cpp も同じ |
| target triple（OS、arch、`msvc` / `gnu` などの ABI） | 実行形式と呼び出し規約。Windows の MSVC と MinGW は C++ 実行時ライブラリも違う |
| C/C++ コンパイラと実行時ライブラリ | Linux: module は `libstdc++.so.6` と glibc の versioned symbol を要求する。この環境で作った Vulkan module は `GLIBCXX_3.4.32` と `GLIBC_2.38` を要求した（実測、`objdump -T`）。本体と同じ runner image（現在は ubuntu-24.04）で作り、配布先の最古の glibc/libstdc++ を下回らないようにする。Windows: MSVC toolset と CRT の種類（`/MD` か `/MT`。build.rs の `LLAMA_STATIC_CRT`）。`/MT` の DLL 同士はヒープを共有しない。macOS: `MACOSX_DEPLOYMENT_TARGET` と SDK |
| `ggml-base` に影響する CMake の値 | `GGML_BACKEND_DL`（`ggml-base` の PUBLIC 定義）、`GGML_SCHED_NO_REALLOC`（同）、`GGML_SCHED_MAX_COPIES`（全 target に定義）、`GGML_MAX_NAME` などの上書き、`CMAKE_BUILD_TYPE`。本体の値は build.rs が決め、`GGML_` 環境変数でも変わる |
| GPU SDK・toolchain の版と GPU の対象 | 本体との ABI ではなく、module が動く端末の条件を決める。CUDA Toolkit の版（必要なドライバーの版）と `CMAKE_CUDA_ARCHITECTURES`、ROCm の版（`libamdhip64.so.<major>` の SONAME）と `GPU_TARGETS`、Vulkan headers と `glslc` の版 |

本体は module が何から作られたかを知る手段を持たない（`ggml_backend_reg` は名前・デバイス・`get_proc_address` だけを返す）。一致の確認は、module と一緒に置く manifest（上の条件と checksum）をアプリがロード前に照合する形になる。形式と照合方法は #1439 で決める。

## 探索設計と OS ごとの配置の制約

### 共通: 信頼する所定のディレクトリだけから読む

#1437 の結果から、探索は次の形にする（実装は #1393 以降）。

- module は、アプリが OS ごとに決めた 1 つのディレクトリ（ユーザーが書き込めない配布物内の場所、または配布物が決める場所）から読む。`load_backends_from_path(dir)` の後に `ggml_backend_reg_count()` が 0 なら `LlamaBackend::init` を呼ばない。0 のまま init すると、llama.cpp は埋め込みの `GGML_BACKEND_DIR`、実行ファイルのディレクトリ、カレントディレクトリを探す。FreeBSD では実行ファイルのディレクトリの取得に失敗すると `.` になる（上記）。
- ディレクトリ走査の代わりに、manifest に載ったファイルだけを `ggml_backend_load(path)` で個別にロードする方法もある。走査では `libggml-<name>-*.so` に合うファイルを全部 `dlopen` するため、照合前のファイルの初期化コードが動く。manifest の照合を意味のあるものにするには、個別ロードのほうが合う。
- `GGML_BACKEND_DIR` の埋め込み（ビルド時の `OUT_DIR`）は配布先では存在しないパスだが、上の reg count の確認があれば使われない。

### Windows（DLL）

コード読みと Microsoft の文書による。Windows 実機では確かめていない。

- 本体の `llama.dll`、`ggml.dll`、`ggml-base.dll` は実行ファイルと同じディレクトリに置く（DLL 探索順の最初がアプリのディレクトリ）。ggml は Windows では module の接頭辞を `ggml-`、拡張子を `.dll` とする。
- module は `LoadLibraryW(フルパス)` でロードされる（`ggml-backend-dl.cpp`）。module 自身はそのパスから読まれるが、module が依存する DLL は標準の探索順で探され、module のディレクトリは探索されない（[Dynamic-link library search order](https://learn.microsoft.com/en-us/windows/win32/dlls/dynamic-link-library-search-order)）。`ggml-base.dll` は本体が先にロードしているため、同名のロード済み DLL が使われる。`vulkan-1.dll` は GPU ドライバーが System32 に入れる。CUDA の `cudart64_*.dll`・`cublas64_*.dll`・`cublasLt64_*.dll` と HIP の DLL は、module と同じサブディレクトリに置いても見つからない。実行ファイルのディレクトリに置くか、PATH にある SDK/ランタイムに任せるか、アプリが `SetDefaultDllDirectories` と `AddDllDirectory` で探索先を足す必要がある。どれを採るかは #1439 で決める。
- zip 配布で module をサブディレクトリ（例 `backends\`）に置くこと自体は制約にならない。

### Linux（RUNPATH/SONAME）

- #1437 の本体には RUNPATH がない。配布では `libllama.so.0`・`libggml.so.0`・`libggml-base.so.0` をアプリ専用のディレクトリ（例 `/usr/lib/cayenchat/`）に置き、本体に `$ORIGIN` 相対の RUNPATH を付ける。本体の NEEDED に 3 つとも入っている（#1437 の `readelf -d`）ため、`libllama` の依存も module の `libggml-base.so.0` も、先にロードされた同じ SONAME に解決される（#1437 の `LD_DEBUG=libs` で確認）。
- **システムのライブラリディレクトリには置かない。** Debian の `libggml0` 0.27.0 が同じ SONAME `libggml-base.so.0` を `/usr/lib/x86_64-linux-gnu/` に置く（実測）。CayenChat の共有ライブラリを同じ場所に置くとファイルが衝突し、RUNPATH がなければ本体が Debian の版を拾うおそれがある。逆に、Debian の ggml module（`/usr/lib/x86_64-linux-gnu/ggml/backends0/`）を CayenChat の探索先にしてはならない（上の実験）。
- GPU module は `CMAKE_SKIP_BUILD_RPATH=ON` で作ると RUNPATH なしになる（実測。#1437 では CMake のビルドディレクトリの絶対パスが入った）。
- `.deb` は現在 `usr/bin/cayenchat` などを置く（`crates/ui/Cargo.toml` の `package.metadata.deb`）。共有ライブラリと module のディレクトリを足すのは #1439 の配布設計の範囲。

### macOS（app bundle・署名）

コード読みと Apple の文書による。macOS 実機では確かめていない。

- `dynamic-link` の `libllama.dylib` などは `Contents/Frameworks/` などに置き、本体に `@executable_path` 相対の `LC_RPATH` を付ける必要がある見込み（install name の確認を含めて未検証）。
- bundle の中身は `codesign` で封印される（現在の package.yml は ad-hoc 署名の後に `codesign --verify --deep --strict`）。bundle 内の module は署名の前に置く。署名後に bundle 内へ module を足すと封印が壊れる。
- Metal module は本体と同じビルドでできるため、ビルド時に bundle へ入れられ、後から足す必要はない。
- 将来 Developer ID と公証（notarization）に移ると hardened runtime が必要になり、library validation により別の Team ID で署名された module はロードできない（[Hardened Runtime](https://developer.apple.com/documentation/security/hardened-runtime)、[Disable Library Validation Entitlement](https://developer.apple.com/documentation/bundleresources/entitlements/com.apple.security.cs.disable-library-validation)）。bundle の外に後から module を足す方式は、この点とダウンロードしたファイルの quarantine を含めて評価が要る。現行の ad-hoc 署名での挙動も未検証。

### FreeBSD（pkg）

- #1377 が前提。CayenChat は FreeBSD 向けの pkg を配布していない。ports/pkg で配る場合、共有ライブラリと module は `${PREFIX}/lib/cayenchat/` のようなアプリ専用のディレクトリに置き、Linux と同じく `$ORIGIN` 相対の RUNPATH を使う。pkg がファイルを管理するため、アプリが後から module を足す方式は pkg と合わない。GPU module は別の pkg（または flavor）にし、本体の pkg に完全一致の版で依存させる形が Debian の例に近い。未検証。

## サイズ

Linux x86_64、この環境のビルド。bytes。圧縮後は対象をまとめた `tar` を `zstd -19`、`xz -9`、`gzip -9` で圧縮した値。strip は `strip --strip-unneeded`。

| 対象 | 非圧縮 | zstd -19 | xz -9 | gzip -9 |
|---|---|---|---|---|
| 現行アプリ `cayenchat`（release、`translation`、llama.cpp 静的） | 101,736,000 | 22,654,792 | 20,068,984 | 31,369,672 |
| 同 strip | 74,767,784 | 20,358,073 | 17,932,484 | 27,886,444 |
| dynamic-backends 本体（PoC 実行ファイル 4,301,016 + `libllama` 5,243,384 + `libggml-base` 881,000 + `libggml` 51,320） | 10,476,720 | 3,069,542 | 2,840,916 | 3,807,206 |
| 同 strip | 8,734,360 | 2,857,518 | 2,646,676 | 3,483,214 |
| CPU module 14 個 | 20,459,744 | 2,303,777 | 1,753,416 | 7,235,174 |
| 同 strip | 19,194,272 | 2,232,843 | 1,704,524 | 6,999,154 |
| Vulkan module（別 CMake ビルド） | 40,922,960 | 5,041,274 | 4,047,356 | 12,545,702 |
| 同 strip | 40,582,816 | 4,979,740 | 3,989,368 | 12,473,214 |

- CPU module 1 個（strip）は 927,872（`x64`）〜1,800,448（`sapphirerapids`）。単独で `zstd -19` にすると `x64` 297,325、`haswell` 398,210。14 個は互いに似ているため、まとめて圧縮すると 1 個あたり約 160 KB まで縮む。
- PoC 本体は CayenChat の GUI を含まない。現行アプリの数字は `release` profile で、正式リリースの `dist`（LTO、strip）では測っていない。現行アプリのうち llama.cpp が占める大きさは分けて測っていない。
- 参考（自前ビルドではない）: Debian trixie-backports の module は、`libggml-vulkan.so` 40,175,960、`libggml-cuda.so`（0.26.0）569,431,680（`.deb` で 96,075,816）、`libggml-hip.so` 1,612,309,968（`.deb` で 115,933,140）。CUDA・HIP は対象 GPU アーキテクチャの数でサイズが大きく変わり、Debian のビルド設定は確かめていない。CayenChat が作る場合の値としては使わない。CUDA・ROCm の module を自前でビルドしたサイズは未測定（SDK がない）。

## ビルド時間

`-j 10`（12 論理 CPU）。依存の取得（`cargo fetch`）は済ませた状態で、sccache・ccache はない。実時間と CPU 時間（user + sys）は bash の `time`、crate ごとの時間は `cargo build --timings`。他の重い処理と並行させずに順に実行した。

| 対象 | 実時間 | CPU 時間 |
|---|---|---|
| 現行アプリ クリーンビルド（`cargo build --release --locked -p cayenchat-ui --features cayenchat-ui/translation`） | 351.5 s | 3,462.7 s |
| うち `llama-cpp-sys-2` の build script（llama.cpp、CPU 1 つ、他の crate と並行） | 150.0 s | — |
| 現行アプリ 再利用ビルド（`crates/translate/src/engine.rs` を touch） | 32.2 s | 167.8 s |
| dynamic-backends 本体 クリーンビルド（#1437 の PoC crate） | 178.3 s | 1,825.1 s |
| うち `llama-cpp-sys-2` の build script（CPU 14 variant を含む） | 170.9 s | — |
| dynamic-backends 本体 再利用ビルド（同じ touch） | 2.7 s | 14.8 s |
| Vulkan module クリーンビルド（configure 1.4 s を除く、`ggml-base` を含む） | 86.0 s | 516.9 s |

- 現行アプリでは、`cayenchat-translate` と `cayenchat-ui` のバイナリが llama.cpp のビルド終了（開始から 319 s）を待ってから作られ、llama.cpp がクリティカルパス上にある。この測定では package.yml の `GGML_AVX` などの `OFF` を設定しておらず、CPU backend は 1 つである点は同じ。
- 再利用ビルドでは、どちらも `llama-cpp-sys-2` は再ビルドされなかった（`Compiling` は `cayenchat-translate` と最終バイナリだけ）。ただしこれは同じ `target` ディレクトリが残っている場合であり、キャッシュを持たない現在の package.yml では毎回クリーンビルドになる。
- GPU module を再利用する場合、本体のビルドに GPU のビルドは入らない（Vulkan なら上の 86.0 s、CPU 時間 516.9 s が毎回は要らない）。CUDA・HIP のビルド時間は未測定。

### CPU variant 全種の負荷

同じソースを CMake で別にビルドし（`BUILD_SHARED_LIBS=ON`、`GGML_BACKEND_DL=ON`、`GGML_CPU_ALL_VARIANTS=ON`、`GGML_NATIVE=OFF`、`GGML_OPENMP=OFF`）、target ごとに時間を分けた。

| target | 実時間 | CPU 時間 |
|---|---|---|
| `ggml-base` | 5.1 s | 17.7 s |
| `ggml-cpu-x64`（1 variant） | 8.4 s | 35.7 s |
| `ggml-cpu-haswell`（1 variant） | 9.7 s | 48.5 s |
| 残り 12 variant | 120.0 s | 601.5 s |
| `llama`（`libllama` と `libggml`。variant はビルド済み） | 25.5 s | 197.8 s |

14 variant の合計は実時間 138.1 s、CPU 時間 685.7 s で、1 variant（35.7〜48.5 s）の 14〜19 倍の CPU 時間になる。variant ごとのファイル数が少なく並列にしにくいため、実時間も CPU 時間ほどは縮まない。

実行時の負荷: 本体の `load_backends_from_path` は、14 個を置いたディレクトリでは 6 回の値が 3.9〜5.5 ms（中央値 4.4 ms）、`zen4` 1 個だけでは 1.3〜2.1 ms（中央値 1.4 ms）。ggml はすべての候補を `dlopen` して score を比べ、選ばれなかった module を閉じる。プロセスの最大 RSS はどちらも 10.9〜11.3 MiB で差は見えなかった（`getrusage` の `ru_maxrss`、デバイス列挙のみ）。

なお、現在の x86_64 配布物の CPU backend は AVX などを無効にした 1 つだけであり、variant を同梱すれば、実行時に CPU に合った variant（この環境では `zen4`）が選ばれる。翻訳速度の差は測っていない。

## 再配布条件

- llama.cpp / ggml（本体・CPU module・各 GPU module のソース）: MIT。現在の `THIRD_PARTY_NOTICES.md` の llama.cpp の表示がそのまま当てはまる。ただし cargo の外で CMake から作る GPU module は `cargo about` の対象にならないため、module を配る場合はその notice を別に用意する。
- Vulkan module: Vulkan-Headers（`vulkan.hpp` などは `Apache-2.0 OR MIT`）を取り込む。Vulkan loader（Apache-2.0）とドライバーはシステム側のものを使い、配らない。`glslc` と SPIRV-Headers はビルド時だけ使う。
- CUDA module: `libcudart`・`libcublas`（と `libcublasLt`）、ドライバーの `libcuda` に依存する（Debian の module と ggml の CMake で確認）。ドライバーは配らない。cudart・cuBLAS を同梱する、または `GGML_STATIC` で静的リンクする場合は、[NVIDIA CUDA EULA](https://docs.nvidia.com/cuda/eula/index.html?type=2) の再配布可能部品と条件を個別に確かめる（未確認）。同梱しない場合は、利用者が CUDA ランタイムを入れる前提になる。
- ROCm/HIP module: `libamdhip64`・`librocblas`・`libhipblas` に依存し、SONAME に ROCm の major 版が入る（Debian のビルドは `libamdhip64.so.5`）。GPU ランタイムはシステムに任せる方針（#1428）のため配らず、module は ROCm の major 版ごとに別の成果物になる。
- Metal: システムの framework で、配るものはない。
- モデル: 従来どおり同梱しない（D098）。

## GPU 実機での検証手順

#1437 の手順 1（本体）と手順 3（実行）を使う。各環境で、OS・arch、GPU 型、ドライバー・ランタイム・SDK の版、本体と module の commit とビルド条件（上の「再利用キーに入れる固定条件」）を記録する。

1. 本体を #1437 の手順 1 でビルドし、依存を確かめる（Linux `readelf -d`、Windows `dumpbin /dependents`、macOS `otool -L`）。本体に GPU ランタイムへの依存がないこと。
2. module を作る。同じ `LLAMA_CPP_SRC` から、#1437 の手順 2 の CMake 設定に、Vulkan は `-DGGML_VULKAN=ON`、CUDA は `-DGGML_CUDA=ON -DCMAKE_CUDA_ARCHITECTURES=<対象>`、HIP は `-DGGML_HIP=ON -DGPU_TARGETS=<対象、Radeon 780M は gfx1103>` を、`-DGGML_CPU=OFF -DCMAKE_SKIP_BUILD_RPATH=ON` とともに渡し、`ggml-<name>` target をビルドする。Windows では拡張子と接頭辞が `ggml-<name>.dll` になる。macOS の Metal は本体のビルドが `<OUT_DIR>/backends` に作るので、その有無を確かめる。
3. 本体の CPU module と GPU module を 1 つのディレクトリに置き、`POC_BACKEND_DIR` をそこにして `devices`、`translate`（`POC_DEVICE=gpu`）、`offload` を実行する。`VK_ICD_FILENAMES` と `GGML_VK_VISIBLE_DEVICES` は付けない。記録すること: デバイスが `Gpu` / `IntegratedGpu` として列挙されること、`runs on ... Gpu`、`offloaded N/M layers to GPU`、翻訳結果が同じモデル・入力の CPU 結果と一致するか。
4. fallback: GPU ランタイムを外した状態（ドライバーなしの端末、または Linux の #1437 の `unshare` 手順）、module が依存する DLL/so が見つからない状態（Windows では CUDA DLL を module と同じサブディレクトリにだけ置く）で、CPU で翻訳できること。Windows では後者で module が飛ばされるかを確かめる（上記の DLL 探索の確認）。
5. 性能を比べる場合は `spec/translation-gpu-research-2026-12-11.md` の比較手順に従う。

CayenChat の GUI に組み込まない段階での確認であり、ここでの成功は GPU 対応の保証ではない。

## 未検証・未測定

- 実 GPU（Radeon 780M の Vulkan・ROCm、NVIDIA の CUDA・Vulkan、Apple Silicon の Metal、Intel GPU）での動作。lavapipe での経路確認に留まる。
- Windows・macOS・FreeBSD・Linux arm64 でのビルド、module のロード、DLL/dylib の探索、署名。上の各節はコード読みと文書による。
- CUDA・HIP・Metal の module のビルド、サイズ、ビルド時間。
- Windows ARM64 で `dynamic-link` + `GGML_BACKEND_DL=ON`（variant なし）が成立するか。
- Debian 0.27.0 の Vulkan module で結果が変わった原因。
- `dist` profile での本体のサイズと、現行アプリの中で llama.cpp が占めるサイズ。
- CPU variant を同梱したときの翻訳速度。
