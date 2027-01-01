# Cayenslate の Windows x64 GPU 追加パッケージ

2027-01-01 時点のビルド・配布手順。対象は通常版と同じ x64 の Cayenslate。Windows ARM64 は対象外。利用者向けの [試験手順](../CAYENSLATE_GPU_ADDONS.ja.md#windows-x64-での-cuda-試験) と [Linux の導入方法](../CAYENSLATE_GPU_ADDONS.ja.md) は別に掲載している。

| 構成 | 作れるもの | 確認済みの範囲 |
|---|---|---|
| 通常版 | CPU と Vulkan を含む ZIP | 現在配布している構成 |
| CUDA | 通常版専用の追加 ZIP を手元で作成 | ドライバーのない Windows で DLL の解決とデバイス列挙まで |
| ROCm/HIP | 実験用の gfx1100 一式 | 通常版の ggml への登録と計算用データの取得まで。アプリ用 manifest は未作成 |

Windows の追加 ZIP は未公開。両社とも実機での翻訳は未確認。ドライバー、Visual C++ ランタイム、モデルは追加 ZIP に含めない。通常版に必要な [Visual C++ ランタイム](../README.ja.md#windows) と対応ドライバーを前提に、利用者が SDK を導入せずに済む構成を検証する。

## CUDA をビルドする

### 通常版を指定する

リポジトリのルートで GitHub CLI と Git Bash を使う。対象タグは `cayenslate-beta`、正式版・RC は `cayenslate-v<version>`。実行するブランチはビルドスクリプトの版を決め、タグが本体のソースと通常版 ZIP を決める。ベータの差し替え中は避ける。マージ前は `--ref master` の代わりに検証ブランチを指定する。

```bash
set -euo pipefail
tag=cayenslate-beta
gh workflow run gpu-modules.yml --ref master -f platform=windows-x86_64 \
  -f backend=cuda -f regular_release="$tag" -f publish=false
gh run list --workflow gpu-modules.yml --event workflow_dispatch --limit 5
```

[GPU modules](../.github/workflows/gpu-modules.yml) は `windows-latest` で通常版のキーを再計算し、対象が一致するときだけ SDK を取得する。既定の GPU は `75-real;80-real;86-real;89-real;90;120a-real`。短縮試験は `-f gpu_targets=90` を追加する。短縮版を全対象の配布候補にしない。キー不一致では本体と同じイメージ、MSVC、llama.cpp、プロファイルで再ビルドする。runner 更新後で旧イメージが使えなければ、本体を通常の手順で更新した後にやり直す。キーを書き換えない。

[addon-build.sh](../scripts/backends/addon-build.sh) は CUDA 13.5.1 の [固定アーカイブ](../scripts/backends/cuda-windows-packages.txt) を使う。Windows のみ `GGML_STATIC=ON` と `CMAKE_CUDA_RUNTIME_LIBRARY=Static` を指定する。生成した Ninja のリンク指定で `cudart_static.lib` を確認し、`cudart.lib` が残れば止める。モジュールと cuBLAS は動的なまま。Linux は shared を維持する。

### 同じ ZIP を手元で組み立てる

Windows x64 で Git Bash の `gh`、`jq`、`tar`、`sha256sum` と PowerShell 7 を用意する。自分の信頼できる実行を選び、同じスクリプト版の Windows checkout を使う。Actions では ZIP 展開後の通常版を検査して試験 ZIP を削除する。7 日間の artifact はモジュール単体、照合ファイル、レポートのみ。次の手順はそのモジュールから cuBLAS 込みの試験 ZIP を作り直す。圧縮日時などで ZIP のハッシュは変わりうる。

```bash
# 上と同じ Git Bash で、一覧の run ID を指定する
read -rp 'Run ID > ' run
gh run watch "$run" --exit-status
out=target/tmp/cuda-"$run"
mkdir -p target/tmp
mkdir "$out"
gh run download "$run" -n cayenslate-cuda-windows-x86_64-build-only -D "$out"
gh release download "$tag" -p '*-windows-x86_64.zip' -D "$out"
(
  cd "$out"
  sha256sum -c cuda.tar.gz.sha256
  sha256sum ./*-windows-x86_64.zip
  cat report.txt
)
```

通常版 ZIP の SHA-256 が run の Summary と、`report.txt` の `source` が対象タグのコミットと一致することを確認する。ビルドログのリンク行で `cudart_static.lib` を確認できない過去の artifact は使わない。ベータが更新されたら前の回のファイルを混ぜない。次の操作は [NVIDIA の条件](https://docs.nvidia.com/cuda/eula/index.html) を確認したうえで行う。ビルド済みなので開発 SDK 一式は不要。

```bash
mkdir "$out/base" "$out/blas"
"$(cygpath -u "$SYSTEMROOT")/System32/tar.exe" -xf "$out"/*-windows-x86_64.zip -C "$out/base"
tar -xzf "$out/cuda.tar.gz" -C "$out"
key=$(jq -er .key "$out/base/backends/manifest.json" | tr -d '\r')
scripts/backends/check-addon.sh "$key" "$out/backends.d/cuda" cuda
read -r path sha < <(grep '^libcublas/' scripts/backends/cuda-windows-packages.txt | tr -d '\r')
curl -fsSL "https://developer.download.nvidia.com/compute/cuda/redist/$path" -o "$out/blas.zip"
echo "$sha  $out/blas.zip" | sha256sum --check --strict
"$(cygpath -u "$SYSTEMROOT")/System32/tar.exe" -xf "$out/blas.zip" -C "$out/blas"
pwsh -NoProfile -File scripts/backends/pack-windows-cuda.ps1 \
  -AddOn "$out/backends.d/cuda" -Cuda "$out/blas/$(basename "$path" .zip)" \
  -Archive "$out/cayenslate-windows-x86_64-cuda.zip"
```

出力は `$out` 内の追加 ZIP と `.zip.sha256`。同名の出力があれば停止する。実行ファイルと同じ階層に cuBLAS 2 本、`backends.d/cuda/` に `ggml-cuda.dll`、`manifest.json`、ライセンス原文 3 件の計 7 ファイル。[CUDA 試験手順](../CAYENSLATE_GPU_ADDONS.ja.md#windows-x64-での-cuda-試験) に従って展開する。DLL をモジュールの隣や PATH にだけ置くとエラー 126 になる。

[Windows の短縮試験](https://github.com/koshian/cayenchat/actions/runs/53114694640) は本体 `d2f4b044`、SM 90 と PTX 90 で 436,878,793 バイト。ZIP 再展開後の `--check-engine gpu` がドライバーなしで `found no device` まで到達した。取得した artifact からの再梱包でも同じサイズと 7 ファイルを確認した。`check-addon.sh` は MIT 表記をバイト単位で比較する。改行差で止まる場合は、Windows 版と同じ改行（この試験では CRLF）の checkout を使い、検査を省略しない。

実機では [CUDA 13.5 のドライバー条件](https://docs.nvidia.com/cuda/archive/13.5.0/cuda-toolkit-release-notes/index.html) を確認する。13.x の互換性の目安は R580 以降で、13.5 の新機能などには R620 以降が必要になる。古いドライバーでは [PTX の実行に制約がある](https://docs.nvidia.com/deploy/cuda-compatibility/latest/minor-version-compatibility.html)。本パッケージの動作下限は実機で決める。

## NVIDIA の再配布確認

[CUDA Toolkit EULA](https://docs.nvidia.com/cuda/eula/index.html) の 1.1.1、1.1.2、1.2、2.2、Attachments A・B を参照。固定した cudart 13.5.76 と cuBLAS 13.11.0.59 の LICENSE は同一で、SHA-256 は `47168f0a8dbfbbbfb80faab15d6dcfbb3d0deeed8f9b15b0f8c4635bd778bd6a`。更新時は新しい原文から再確認する。

- Attachment A は Windows の `cublas.dll`、`cublasLt.dll` と版付きの名前を扱う。`cudart_static.lib`、`cudadevrt.lib` も明記されている。リンクしたオブジェクトコードを含め、これらに限定する。旧 `cudart.lib` は列挙されていない。[Windows の hybrid 方式](https://docs.nvidia.com/cuda/cuda-compiler-driver-nvcc/index.html) の動作だけでは再配布可否を判断できない。
- cuBLAS には Attachment B の 6～10、18 などの第三者表示がある。`LICENSE-CUDA-EULA.txt` を全文保持し、`LICENSE-CCCL.txt` と `LICENSE-llama.cpp-MIT.txt` も含める。[梱包処理](../scripts/backends/pack-windows-cuda.ps1) は EULA と DLL 2 本のハッシュを固定している。`nvblas64_13.dll`、開発ツール、ドライバーは対象外。
- 1.1.2 は本体の独自機能、SDK 部分へのアクセスを当該アプリに限定すること、整合する利用条件、権利保護や違反認知時の通知・履行等を求める。サンプルの改変・派生物を含める場合は指定の表示も必要。1.2 は SDK 単体の配布や SDK 自体にオープンソース条件を課すことを制限する。Cayenslate のライセンスを NVIDIA 部分に適用しない。
- 配布案は通常版と同じページで、その版の翻訳機能にしか使えない追加分として案内し、利用条件をダウンロード前に表示する。**別 ZIP の公開が 1.1.1 と 1.1.2 を満たすか**は DLL の名前だけでは確定しない。別 ZIP で提供する構成、アクセス制限と利用条件の扱いに疑義が残る場合の照会先は EULA 2.5 の NVIDIA 窓口。確認前に再配布を開始しない。

## ROCm のビルドと配布物の確認

[Windows での実験記録](https://github.com/koshian/cayenchat/blob/472de137e43a4c980613e5b1d712265a922389bc/spec/windows-gpu-addon-experiment-2027-01-01.md) と [実行した workflow](https://github.com/koshian/cayenchat/blob/10c9fa38565f4d4595f79e55c2e8dce9db8bbb1b/.github/workflows/gpu-modules.yml) を参照。通常の workflow は Windows HIP を拒否する。実験ブランチはベータ ZIP のハッシュを固定しているため、更新されたベータでは止まる。再試験時は本体と依存ソースの組み合わせを先に確認する。

1. Windows x64 で Visual Studio の C++ ツール、CMake、Ninja、Python を用意し、短い作業パスに通常版の `backends/manifest.json` のキーにある `llama_cpp` と同じ [llama.cpp](https://github.com/ggml-org/llama.cpp/tree/1579b02545274244eb159d204218d8dfab37baf0) を `llama` として checkout する。以下はそのコミットと gfx1100 に限った実験。x64 開発者用 PowerShell 7 で各コマンドの成功を確認する。
2. 仮想環境に [ROCm 10.0.0](https://rocm.docs.amd.com/en/docs-10.0.0/install/rocm.html) を用意し、上流の設定でモジュールだけをビルドする。開発者用の SDK は配布物に丸ごと入れない。

```powershell
python -m venv .venv
.\.venv\Scripts\Activate.ps1
python -m pip install --index-url https://stable.repo.amd.com/rocm/whl-next/ "rocm[libraries,devel,device-gfx1100]==10.0.0"
rocm-sdk init
$env:HIP_PATH = (rocm-sdk path --root).Trim()
$env:CMAKE_PREFIX_PATH = (rocm-sdk path --cmake).Trim()
$env:HIP_DEVICE_LIB_PATH = "$env:HIP_PATH/lib/llvm/amdgcn/bitcode"
$env:HIP_PLATFORM = 'amd'
$env:LLVM_PATH = "$env:HIP_PATH/lib/llvm"
$env:PATH = "$(rocm-sdk path --bin);$env:PATH"
cmake -S llama -B b -G 'Ninja Multi-Config' `
  "-DCMAKE_PREFIX_PATH=$env:HIP_PATH" "-DHIP_PATH=$env:HIP_PATH" `
  "-DCMAKE_C_COMPILER=$env:LLVM_PATH/bin/clang.exe" `
  "-DCMAKE_CXX_COMPILER=$env:LLVM_PATH/bin/clang++.exe" `
  "-DCMAKE_HIP_COMPILER=$env:LLVM_PATH/bin/clang.exe" `
  -DCMAKE_C_FLAGS=-Wno-error=incompatible-pointer-types `
  -DGGML_BACKEND_DL=ON -DGGML_NATIVE=OFF -DGGML_CPU=OFF -DGGML_HIP=ON `
  -DAMDGPU_TARGETS=gfx1100 -DLLAMA_BUILD_COMMON=OFF -DLLAMA_BUILD_TESTS=OFF `
  -DLLAMA_BUILD_TOOLS=OFF -DLLAMA_BUILD_EXAMPLES=OFF -DLLAMA_BUILD_SERVER=OFF
cmake --build b --config Release --parallel 3 --target ggml-hip
dumpbin /dependents b\bin\Release\ggml-hip.dll
```

[ZIP の組み合わせ試験](https://github.com/koshian/cayenchat/actions/runs/53110959030) では 258 ファイル、135,282,163 バイト。表記と manifest を足す前のサイズで、対象を増やすと変わる。実験では開発用の環境と GPU 用データの取得を分けた。

| 展開先 | 内容 |
|---|---|
| `backends.d/hip/` | AMD clang 23 製の `ggml-hip.dll` |
| `cayenslated.exe` の隣 | `amdhip64_7.dll`、`rocm_kpack.dll`、`amd_comgr.dll` |
| `backends/` | `hipblas.dll`、`rocblas.dll`、`rocsolver.dll`、`libhipblaslt.dll`、`origami.dll` |
| `backends/rocblas/library/`、`backends/hipblaslt/library/gfx1100/` | device wheel の対応する `bin/` 以下のデータ |
| `.kpack/` | `blas_lib_gfx1100.kpack` |

BLAS の DLL は `../.kpack/` を参照する。[配置比較](https://github.com/koshian/cayenchat/actions/runs/53109472449) では DLL を実行ファイルの隣に平置きすると 3 件とも取得に失敗し、上の配置で成功した。通常版の DLL 探索制限を維持する。実験では通常版の MSVC 製 `ggml.dll` が ROCm を登録できた。製品化には本体キーとモジュール側の clang、SDK、対象 GPU の組み合わせを記録して互換性を検証し、正規の manifest を使って `cayenslated.exe` からの読み込みを試す。MSVC のキーを流用して検査を通さない。

### AMD のライセンスを集める

[TheRock 10.0](https://github.com/ROCm/TheRock/releases/tag/therock-10.0) と [AMD 公式 wheel](https://stable.repo.amd.com/rocm/whl-next/) の Windows x64 版を確認した。[ROCm の一覧](https://rocm.docs.amd.com/en/docs-10.0.0/about/license.html) に加え、配るバージョンの原文を参照する。次のハッシュは取得したファイルから計算した照合値。AMD の署名ではない。

```text
rocm-sdk-core==10.0.0 --hash=sha256:066195cb0f7df02e6009facb17652dd992d13fae44d87652e5ab928d5b4f0851
rocm-sdk-libraries==10.0.0 --hash=sha256:bfc7a1bd3b6050fb4d36d8ac2eea80d3afd70c5604a29142463d6cb890fc73bf
rocm-sdk-device-gfx1100==10.0.0 --hash=sha256:db39cbc5aae7a67c73d76692899a6a89bbc10eafc92f856f48e9c03247a91f8e
rocm-sdk-devel==10.0.0 --hash=sha256:3ca92d4af9b31113ec21f826c8e5a7f1c30a702438f6e9dc98bceb0fccd95993
```

上の 4 行を `wheels.txt` に保存し、Windows x64 で `python -m pip download --index-url https://stable.repo.amd.com/rocm/whl-next/ --no-deps --only-binary=:all: --require-hashes -r wheels.txt -d wheels`。wheel は ZIP として開ける。開発用 wheel 内の `rocm_sdk_devel/_devel.tar` にある `_rocm_sdk_devel/share/doc/` を以下では `doc/` と記す。著作権表示・条件・免責を含む**原文全体**を、由来が分かる別々の名前で追加分に収録する。

| 対象 | 収録・確認する原文 |
|---|---|
| HIP、CLR、hipamd | [CLR の MIT](https://github.com/ROCm/rocm-systems/blob/6b0e43f341195e203754e08f850e437ff2fc09f9/projects/clr/LICENSE.md)。同じ版の HIP、hipamd も同一の内容 |
| KPack | [KPack の MIT](https://github.com/ROCm/rocm-systems/blob/6b0e43f341195e203754e08f850e437ff2fc09f9/shared/kpack/LICENSE)。[リンク先](https://github.com/ROCm/rocm-systems/blob/6b0e43f341195e203754e08f850e437ff2fc09f9/shared/kpack/runtime/CMakeLists.txt) の [msgpack-cxx 7.0.0](https://github.com/msgpack/msgpack-c/tree/cpp-7.0.0) の COPYING と LICENSE_1_0.txt、[zstd 1.5.7](https://github.com/facebook/zstd/blob/v1.5.7/LICENSE) の BSD 条件も含める |
| COMGR | core wheel の `_rocm_sdk_core/share/doc/amd_comgr/LICENSE.txt`。Apache 2.0、LLVM 例外と旧 NCSA 条件を含む。devel 側は参照リンク |
| hipBLAS、rocBLAS、hipBLASLt、origami | `doc/{hipblas,hipblas-common,rocblas,hipblaslt,origami}/LICENSE.md`。MIT に加え hipBLAS と rocBLAS 内の第三者表示も残す |
| rocSOLVER | `doc/rocsolver/LICENSE.md`。AMD の BSD 条件に加え LAPACK・MAGMA の表示、免責、推奨を示唆しない条件も残す |
| 計算用データ | `doc/rocsparse/LICENSE.md`（MIT）も必要。[Tensile](https://github.com/ROCm/rocm-libraries/blob/8d1ae90eff7d022f26019ec55b2ec6a7674b3112/shared/tensile/LICENSE.md) の MIT も収録候補。下記参照 |
| モジュールに取り込むコード | llama.cpp の MIT、[Device Libraries](https://github.com/ROCm/llvm-project/blob/8f497e0992fb7513f7f78a6f6b6f1056c375e961/amd/device-libs/LICENSE.TXT)、[LLVM](https://github.com/ROCm/llvm-project/blob/8f497e0992fb7513f7f78a6f6b6f1056c375e961/LICENSE.TXT)。使用したヘッダーも確認し `doc/{hipcub,rocprim,rocthrust,half}/LICENSE*` 等の原文を含める |

**DLL 一覧にない rocSPARSE を忘れないこと。** `blas_lib_gfx1100.kpack`（SHA-256 `144b6acb8fe24014a80ef96fbc2659a0cd56ebf4e93570c1d26d4b6d1e8fed4a`）の目録は 653 件。rocSPARSE 337、rocSOLVER 247、rocBLAS 67、hipBLASLt 2 件が含まれる。上記 BLAS 関連 5 件と rocSPARSE の原文は [固定版のソース](https://github.com/ROCm/rocm-libraries/tree/8d1ae90eff7d022f26019ec55b2ec6a7674b3112) と改行を除き一致した。GPU を追加する際も各アーカイブの目録と [TheRock の収録定義](https://github.com/ROCm/TheRock/blob/therock-10.0/math-libs/BLAS/artifact-blas.toml) を照合する。

[HIP SDK 7.2 の Windows 配布指針](https://rocm.docs.amd.com/projects/install-on-windows/en/latest/conceptual/deployment-guidelines.html) はドライバー提供の HIP runtime の利用を案内する。一方、[llama.cpp の Windows ビルド](https://github.com/ggml-org/llama.cpp/blob/1579b02545274244eb159d204218d8dfab37baf0/.github/workflows/release.yml#L1055-L1101) は版の混在を避けるため 3 本を同梱する。旧 SDK の説明をそのまま TheRock 10.0.0 の許諾と解釈しない。公開前に runtime 3 本の配布方法、静的に取り込んだ第三者コード、生成済みデータに適用する条件を確認する。データ単独の表記は wheel の目録で確認できていない。

## 実機確認と配布判断

1. 対象 SDK が入っていない PC で本体のみ、追加 ZIP 展開後、追加分削除後を比較する。毎回デーモンを止め、CPU 指定の `--check-engine` と GPU 指定の `--check-engine gpu` を記録する。GPU なしのランナーでは終了コード 0 かつ `found no device` でも正常。実機では GPU 名と `CUDA:` または `ROCm:` を確認する。
2. 通常版でローカルモデルをダウンロードし GPU を選んでおく。デーモンを止めた後、試験用本体のフォルダーで PowerShell を二つ開く。ベータ・正式版の通常の設定を使う。設定領域が異なる Test Build には適用しない。

```powershell
# 端末 A
.\cayenslated.exe --endpoint '\\.\pipe\cayenslated-v2' --models "$env:APPDATA\CayenChat\models"
```

```powershell
# 端末 B
'Hello, how are you?' | .\cayenslate.exe --from en --to ja
```

3. 端末 A の `GPU device` は選択時のログ。`translation runs on the CPU` が出たら CPU に切り替わっている。実際の翻訳結果と対象プロセスの GPU 使用状況を併せて確認する。再起動後も同じ入力を試す。OS、GPU、ドライバー、モデル、本体の SHA、追加 ZIP のハッシュ、使用バックエンドを記録する。終了後は元の Cayenslate を起動して共有の登録先を戻す。
4. 公開前に通常版のキーとコミットの一致、既存ファイルへの上書きがないこと、許可したファイルと原文、ハッシュを再確認する。CUDA の試験 ZIP は必ず新しい作業フォルダーで作る。AMD では通常版の `backends/` を削除せず追加物だけを除去できる手順も検証する。
5. 公開するときは、通常版と同じリリースページに対象版が分かる ZIP と SHA-256 を添え、対象 GPU、確認済みドライバー、実機確認範囲、使用条件、導入と復旧の案内を示す。現行の `publish=true` は Windows では使えない。利用条件が未確認の試験 ZIP、別版の ZIP、Actions のモジュール単体をそのまま公開しない。
