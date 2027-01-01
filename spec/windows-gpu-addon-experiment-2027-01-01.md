# Windows x64 で GPU ドライバー以外の追加導入を省く実験（2027-01-01）

対象は [#2113](https://github.com/koshian/cayenchat/issues/2113) の続き。導入済みの通常版とその前提（Visual C++ ランタイム等）、対応 GPU とドライバーがある PC で、利用者は追加 ZIP を一つ展開するだけにしたい。通常版は CPU と Vulkan のまま。実験は専用ブランチで実施し、追加 ZIP は公開していない。

## 実験の前提

- Cayenslate の Windows x64 ベータ（d2f4b044、ZIP の SHA-256 は `29bf61bbea1939e74bffd85bd7e28e2a1e9bd5de6eb71699b6009fb2466f929d`）。llama-cpp-rs は 8540b18e、llama.cpp は 1579b025、MSVC は 14.52.37025。ベータは更新されるので再実行時は対象を確認する。
- [読み込み側](../crates/translate/src/modules.rs) の `restrict_dll_search` を維持する。依存 DLL の探索先は実行ファイルのディレクトリ、`backends`、System32。追加モジュールは `backends.d/<backend>` の manifest で検査される。SDK の PATH やカレントディレクトリに頼らない。
- Windows のホストランナーに対象 GPU はない。DLL の読み込み、デバイスの列挙、GPU 計算用コードの取得、実機での翻訳はそれぞれ異なる確認項目。

## NVIDIA CUDA

[従来のビルド](https://github.com/koshian/cayenchat/actions/runs/52950913771) の `ggml-cuda.dll` は 189,388,288 バイト。通常版と同じキーと Windows の MIT 表記で `check-addon.sh` が通った（Linux checkout の LF と Windows 配布物の CRLF は異なる）。SM 75、80、86、89、90、120a と PTX 90 の既存構成。配布ファイルを想定し、`backends.d/cuda/` と、実行ファイルの隣に置く次の DLL をローカルで ZIP 化した。合計 **554,510,112 バイト**。これは従来のリンク方式での実測。

| DLL | バイト |
|---|---:|
| `cublas64_13.dll` | 45,290,096 |
| `cublasLt64_13.dll` | 462,043,760 |

[固定済みの SDK](../scripts/backends/cuda-windows-packages.txt) の CUDA 13.5.1、cuBLAS 13.11.0.59 と cudart 13.5.76 を SHA-256 で照合。2 パッケージと従来の追加モジュールの EULA は同じ SHA-256（`47168f0a8dbfbbbfb80faab15d6dcfbb3d0deeed8f9b15b0f8c4635bd778bd6a`）。[NVIDIA の規約](https://docs.nvidia.com/cuda/eula/index.html) の Attachment A は Windows の cuBLAS 2 種と版付きの名前を扱い、`cudart_static.lib` も明記している。従来の `cudart.lib` は明記されていない。[nvcc の説明](https://docs.nvidia.com/cuda/cuda-compiler-driver-nvcc/index.html) によると Windows の従来の shared 指定は hybrid になり、組み込むローダーがディスプレイドライバーからランタイムを読む。配布前に同梱対象と配布形態を 1.1.2 の条件にも照らすこと。ドライバー自体は同梱しない。

[リンク方式を変更した Windows 実験](https://github.com/koshian/cayenchat/actions/runs/53108665989) では SM 90 と PTX 90 だけを対象にした。[llama.cpp の分岐](https://github.com/ggml-org/llama.cpp/blob/1579b02545274244eb159d204218d8dfab37baf0/ggml/src/ggml-cuda/CMakeLists.txt#L162-L175) に合わせ `GGML_STATIC=ON` と `CMAKE_CUDA_RUNTIME_LIBRARY=Static` を指定。Ninja が列挙したライブラリに `cudart_static.lib` と `cudadevrt.lib` があり、`cudart.lib` はなかった。モジュールは引き続き DLL（70,964,224 バイト）で、追加 ZIP は **436,865,210 バイト**。対象 GPU 数が異なるので、従来構成との差はリンク方式による削減量を示さない。

- [探索試験](../scripts/backends/verify-windows-addon.ps1) で cuBLAS なし、PATH だけ、追加モジュールの隣だけの 3 通りは Windows エラー 126。実行ファイルの隣に置くと読み込み成功。
- ZIP 展開後に PATH を Windows と System32 に限定し CUDA_PATH を削除。ベータ本体の `cayenslated.exe --check-engine gpu` が追加分を読み、`ggml-cuda.dll ... found no device` まで到達した。追加分削除後も終了コード 0。CPU 指定では追加モジュールを読まない。
- 現行の全対象を新しいリンク方式で再ビルドする作業と、実機でのドライバー下限、PTX の実行可否は残る。

## AMD ROCm

[Windows ビルドと登録試験](https://github.com/koshian/cayenchat/actions/runs/53108567391) では、Windows 2022 ランナー、ROCm 10.0.0 の AMD clang 23、gfx1100 で、固定した llama.cpp の `ggml-hip` ターゲットを直接ビルドできた（88,060,928 バイト）。通常版の MSVC 製 `ggml-base.dll` と組み合わせ、DLL の読み込みと登録情報の取得を別プロセスで比較した。モジュール単体と上流の 3 本追加だけでは読み込めず、8 本で API 3、登録名 ROCm、デバイス数 0 となった。

[一式での試験](https://github.com/koshian/cayenchat/actions/runs/53110959030) では下記の配置に `backends.d/hip/ggml-hip.dll` を加え、計 258 ファイル、364,753,805 バイトを ZIP にした。圧縮後 **135,282,163 バイト**。再展開後に [probe-windows-hip.py](../scripts/backends/probe-windows-hip.py) から通常版の `ggml.dll` の `ggml_backend_load` に渡し、ROCm の登録に成功した。アプリの manifest も配布表記も含まない実験用の構成。アプリがこの ZIP をそのまま認識するわけではない。

[上流の手順](https://github.com/ggml-org/llama.cpp/blob/1579b02545274244eb159d204218d8dfab37baf0/.github/workflows/release.yml#L1055-L1101) はランタイム 3 本を配り、他のライブラリを環境側に頼る。[AMD の公式配布元](https://stable.repo.amd.com/rocm/whl-next/) の Windows 向け `rocm-sdk-core`、`rocm-sdk-libraries`、`rocm-sdk-device-gfx1100` 各 10.0.0 で、次の配置を試した。3 本のランタイムのほか、hipBLAS → rocSOLVER / rocBLAS → hipBLASLt → origami の依存がある。

```text
Cayenslate/
  amdhip64_7.dll  amd_comgr.dll  rocm_kpack.dll
  .kpack/blas_lib_gfx1100.kpack
  backends/
    hipblas.dll  rocblas.dll  rocsolver.dll  libhipblaslt.dll  origami.dll
    rocblas/library/...
    hipblaslt/library/gfx1100/...
```

[配置の比較](https://github.com/koshian/cayenchat/actions/runs/53109472449) と [ZIP 再展開試験](https://github.com/koshian/cayenchat/actions/runs/53109762118) は [probe-windows-kpack.py](../scripts/backends/probe-windows-kpack.py) を参照。DLL に埋め込まれた `.kpackrf` は `../.kpack/blas_lib_@GFXARCH@.kpack` を参照する。AMD の `kpack_load_code_object` に実物のメタデータ、DLL の場所、gfx1100 とインデックス 0 を渡した。`.kpack` はアプリ直下に固定した。

| DLL | アプリ直下 | backends 配下と ZIP 再展開後の取得バイト数 |
|---|---|---:|
| rocblas.dll | status 13 | 1,656,312 |
| rocsolver.dll | status 13 | 130,272 |
| libhipblaslt.dll | status 13 | 24,864 |

依存ファイル 257 個は計 276,692,877 バイト、ZIP は **117,980,343 バイト**。別プロセスで hipblas.dll を読み、8 本のロード元が展開先であることを確認した。このサイズに ggml-hip.dll は含まない。取得した 3 個の ELF は実行していない。Tensile の選択、他の GPU 世代、実機でのドライバーとの組み合わせは未確認。

[AMD の Windows HIP SDK 7.2 向け指針](https://rocm.docs.amd.com/projects/install-on-windows/en/latest/conceptual/deployment-guidelines.html) はドライバー提供の HIP runtime を利用する方針。今回試した TheRock 10.0.0 と異なる。上流が 3 本を同梱する理由はドライバー側との版のずれ。これだけで再配布の可否は決められない。[ROCm のライセンス一覧](https://rocm.docs.amd.com/en/docs-10.0.0/about/license.html) と配布時の一次資料でランタイム、ライブラリ、GPU データごとの表記と再配布条件を確認する。

## 配布に向けた順序

1. CUDA を先行候補とする。全対象の再ビルド後、配布用 ZIP の作成段階でのみ指定の cuBLAS 2 本を足す。既存の `check-addon.sh` が検査するモジュール単体は維持し、外側の ZIP にも許可ファイル一覧とハッシュの検査を加える。対象版、対応 GPU、利用条件、削除するファイルを明記する。
2. HIP では [build-key.sh](../scripts/backends/build-key.sh) が Windows のコンパイラに MSVC を想定する。ベータ本体のキーは維持し、追加モジュールを作った実際の clang、SDK、対象 GPU を別に記録して、検証済みの組み合わせだけを配布対象とする。通常版のキー照合を緩めない。現状の `addon-build.sh` による Windows HIP ビルドと、アプリの manifest 経由の読み込みは未検証。まず gfx1100 に範囲を絞る。
3. SDK 未導入の Windows x64 で、通常版のみ、追加 ZIP 展開後、削除後の 3 状態を比較する。各回で daemon を終了して起動し直す。展開先に既存の別版 DLL があれば上書きしない。削除時は追加物だけをファイル単位で取り除く。`backends` には通常版の CPU と Vulkan もあるためディレクトリごと消さない。
4. 実機では同じモデルと入力を使い、`--check-engine gpu` の列挙だけで合格にしない。選択されたバックエンドとモデルの GPU への転送、翻訳完了、再起動後の再翻訳を確認する。CPU / Vulkan への意図しない切替を除外し、追加分の削除後には従来の動作が戻るかを調べる。GPU 型番、ドライバー版、ロード元の DLL、モデル、ログを記録する。
