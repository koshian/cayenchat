# Cayenslate の Windows x64 GPU 追加パッケージ

2027-01-02 時点のビルド・配布手順。対象は通常版と同じ x64 の Cayenslate。Windows ARM64 は対象外。利用者向けの [試験手順](../CAYENSLATE_GPU_ADDONS.ja.md#windows-x64-での-cuda-試験) と [Linux の導入方法](../CAYENSLATE_GPU_ADDONS.ja.md) は別に掲載している。

| 構成 | 作れるもの | 確認済みの範囲 |
|---|---|---|
| 通常版 | CPU と Vulkan を含む ZIP | 現在配布している構成 |
| CUDA | ベータ用の追加 ZIP（cuBLAS 込み） | 全対象ビルド、ドライバーのない Windows でデバイス列挙、依存 DLL 不足と復旧まで |
| ROCm/HIP | gfx1100 用ベータ追加 ZIP（HIP ランタイムを除外） | ドライバー由来の DLL で計算用データを取得し、通常版デーモンでモジュールを読み込み。実機は未検証 |

Windows CUDA と ROCm の追加 ZIP はベータのみ。通常版の公開後に別途ビルドする。両社とも実機での翻訳は未確認。ドライバー、Visual C++ ランタイム、モデルは追加 ZIP に含めない。通常版に必要な [Visual C++ ランタイム](../README.ja.md#windows) と対応ドライバーを前提に、利用者が SDK を導入せずに済む構成を検証する。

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

Windows x64 で Git Bash の `gh`、`jq`、`tar`、`sha256sum` と PowerShell 7 を用意する。自分の信頼できる実行を選び、同じスクリプト版の Windows checkout を使う。Actions では ZIP 展開後の通常版を検査して試験 ZIP を削除する。7 日間の artifact はモジュール一式、照合ファイル（通常版 ZIP のハッシュを含む）、レポートのみ。次の手順はそのモジュールから cuBLAS 込みの試験 ZIP を作り直す。圧縮日時などで ZIP のハッシュは変わりうる。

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

通常版 ZIP の SHA-256 が run の Summary と、`report.txt` の `source` が対象タグのコミットと一致することを確認する。ビルドログのリンク行で `cudart_static.lib` を確認できない過去の artifact は使わない。次の操作は [NVIDIA の条件](https://docs.nvidia.com/cuda/eula/index.html) を確認したうえで行う。ビルド済みなので開発 SDK 一式は不要。

ビルド中にベータが更新された場合は組み立てを止める。過去の試験を再現する場合に限り、通常版を作った Cayenslate Beta の実行から `gh run download <通常版の run ID> -n windows-x86_64 -D <空のディレクトリ>` で当時の ZIP を取得できる。保存期限内に元の SHA-256 とソースを照合し、その組み合わせに固定する。新しいベータの配布候補は更新後の通常版から作り直す。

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

出力は `$out` 内の追加 ZIP と `.zip.sha256`。同名の出力があれば停止する。実行ファイルと同じ階層に cuBLAS 2 本と `CUDA-NOTICE.txt`、`backends.d/cuda/` に `ggml-cuda.dll`、`manifest.json`、ライセンス原文 3 件の計 8 ファイル。[CUDA 試験手順](../CAYENSLATE_GPU_ADDONS.ja.md#windows-x64-での-cuda-試験) に従って展開する。DLL をモジュールの隣や PATH にだけ置くとエラー 126 になる。

[Windows の短縮試験](https://github.com/koshian/cayenchat/actions/runs/53114694640) は本体 `d2f4b044`、SM 90 と PTX 90 で 436,878,793 バイト。ZIP 再展開後の `--check-engine gpu` がドライバーなしで `found no device` まで到達した。取得した artifact からの再梱包でも同じサイズと 7 ファイルを確認した。`check-addon.sh` は MIT 表記をバイト単位で比較する。改行差で止まる場合は、Windows 版と同じ改行（この試験では CRLF）の checkout を使い、検査を省略しない。

実機では [CUDA 13.5 のドライバー条件](https://docs.nvidia.com/cuda/archive/13.5.0/cuda-toolkit-release-notes/index.html) を確認する。13.x の互換性の目安は R580 以降で、13.5 の新機能などには R620 以降が必要になる。古いドライバーでは [PTX の実行に制約がある](https://docs.nvidia.com/deploy/cuda-compatibility/latest/minor-version-compatibility.html)。本パッケージの動作下限は実機で決める。

### 全対象と本体同梱版の検証記録

2027-01-01 の [全対象ビルド](https://github.com/koshian/cayenchat/actions/runs/53119550889) は、[通常版](https://github.com/koshian/cayenchat/actions/runs/53079844925) と同じ `d2f4b044` を使用。実コードは SM 75、80、86、89、90、120a、PTX は 90。追加 ZIP は 555,224,138 バイト。ビルド中にベータが `9467aca1` へ更新され、[最初の組み立て](https://github.com/koshian/cayenchat/actions/runs/53128467037) は通常版の SHA-256 不一致で停止した。元の通常版 ZIP（SHA-256 `29bf61bbea1939e74bffd85bd7e28e2a1e9bd5de6eb71699b6009fb2466f929d`）を取得し直した。以下はこの組み合わせに限った結果。

[同梱試験](https://github.com/koshian/cayenchat/actions/runs/53128746341) では [検証用 workflow](https://github.com/koshian/cayenchat/blob/ad22821923eeb20df919f7be402e91ce21b20e03/.github/workflows/gpu-modules.yml#L93-L179) で次を確認した。ZIP は試験中にのみ作成し、公開していない。

1. 当時は通常版に検査済みの追加分 7 ファイルと試験用の `CUDA-NOTICE.txt` を加え、`cayenslate-windows-x86_64-with-cuda.zip`（588,636,720 バイト）を作成。空白と日本語を含む別フォルダーに展開し、全 36 ファイルのうち通常版 28 件すべての SHA-256 が元と一致した。現在は追加 ZIP に案内が入るため、展開後に上書きしない。
2. PATH を Windows のシステムディレクトリに限定し、CLI のヘルプ、CPU の検出、GPU の列挙を確認。CUDA モジュールは `found no device` に到達した。実機での推論は未検証。
3. `cublasLt64_13.dll` を外すと CUDA は `LoadLibraryExW failed` で拒否され、CPU は引き続き検出された。残りの CUDA モジュールと cuBLAS を除去すると、CUDA の読み込みを試みず CPU が検出された。

2027-01-02 の [日英の案内を含む再試験](https://github.com/koshian/cayenchat/actions/runs/53229143280) では同じ `d2f4b044` の成果物を使い、同梱版の再展開後に文面、ライセンス原文 3 件の場所、ソースへのリンクを確認した。通常版 28 件の照合と上記の動作確認も通過した。

## NVIDIA の再配布確認

[CUDA Toolkit EULA](https://docs.nvidia.com/cuda/eula/index.html) の 1.1.1、1.1.2、1.2、2.2、Attachments A・B を参照。固定した cudart 13.5.76 と cuBLAS 13.11.0.59 の LICENSE は同一で、SHA-256 は `47168f0a8dbfbbbfb80faab15d6dcfbb3d0deeed8f9b15b0f8c4635bd778bd6a`。更新時は新しい原文から再確認する。

- Attachment A は Windows の `cublas.dll`、`cublasLt.dll` と版付きの名前を扱う。`cudart_static.lib`、`cudadevrt.lib` も明記されている。リンクしたオブジェクトコードを含め、これらに限定する。旧 `cudart.lib` は列挙されていない。[Windows の hybrid 方式](https://docs.nvidia.com/cuda/cuda-compiler-driver-nvcc/index.html) の動作だけでは再配布可否を判断できない。
- cuBLAS には Attachment B の 6～10、18 などの第三者表示がある。`LICENSE-CUDA-EULA.txt` を全文保持し、`LICENSE-CCCL.txt` と `LICENSE-llama.cpp-MIT.txt` も含める。[梱包処理](../scripts/backends/pack-windows-cuda.ps1) は EULA と DLL 2 本のハッシュを固定している。`nvblas64_13.dll`、開発ツール、ドライバーは対象外。
- 1.1.2 は本体の独自機能、SDK 部分へのアクセスを当該アプリに限定すること、整合する利用条件、権利保護や違反認知時の通知・履行等を求める。サンプルの改変・派生物を含める場合は指定の表示も必要。1.2 は SDK 単体の配布や SDK 自体にオープンソース条件を課すことを制限する。Cayenslate のライセンスを NVIDIA 部分に適用しない。
- [NVIDIA の配布ガイド 17.4.1](https://docs.nvidia.com/cuda/cuda-c-best-practices-guide/index.html#cuda-toolkit-library-redistribution) はビルド時の DLL をアプリと一緒に配り、ドライバーは利用者が用意する形を説明している。追加 ZIP 単独の提供が EULA 1.1.1・1.1.2 を満たすと明示した記述は確認できなかった。単独配布を選ぶ場合の照会先は EULA 2.5 の NVIDIA 窓口。

**ベータでは本体と同じリリースページで Cayenslate 専用の追加 ZIP を配る。** [#2137 のプロジェクト見解](https://github.com/koshian/cayenchat/issues/2137) に基づく。通常版と対応付け、CUDA を使うためのモジュールと依存ライブラリを一緒に提供する。NVIDIA 製 DLL だけの配布や別タグでの公開は行わない。この形態について NVIDIA や専門家の確認は得ていない。

### Windows CUDA 追加 ZIP の公開と利用条件の表示

文面は [CUDA-NOTICE.txt](../scripts/release/CUDA-NOTICE.txt) で日英をまとめて管理する。梱包時に `manifest.json` の `package.source` からソースへのリンクを付ける。案内を更新するときは NVIDIA の原文、対象 DLL、静的に取り込むコード、第三者表示のパスを照合する。違反またはその疑いを把握した場合は、配布者が EULA 1.1.2 項 6 に従い NVIDIA への書面での通知と契約条件の履行に対応する。

[Cayenslate Beta](../.github/workflows/cayenslate-beta.yml) は通常版を公開した後、Linux の追加分と並行して Windows x64 の CUDA を全対象でビルドする。ビルド済みの DLL を実行するのは読み取り専用のジョブに限る。

[公開ジョブ](../scripts/backends/windows-beta.sh) は通常版のタグ・リリース・コミットと SHA-256 を照合し、この run のモジュール、互換性キー、対象 GPU、ライセンス原文を検査する。固定した NVIDIA のアーカイブから cuBLAS を取得して別 ZIP を作り直す。ZIP 直下の案内を[共通の検査](../scripts/release/cuda-notice.sh)で本文とコミットまで照合する。公開直前に通常版を再確認して、日英の案内、`cayenslate-windows-x86_64-cuda.zip` と `.zip.sha256` を追加する。

[Windows のリハーサル](https://github.com/koshian/cayenchat/actions/runs/53246054110) では `d2f4b044` の成果物で公開操作を模擬し、通常版の上に別 ZIP を展開してドライバーなしでデバイス列挙まで確認した。[再試行の検証](https://github.com/koshian/cayenchat/actions/runs/53246514447) では本文更新直後のアップロード失敗を模擬し、再実行で案内が重複しないことも確認した。

## ROCm のビルドと配布物の確認

[GPU modules](../.github/workflows/gpu-modules.yml) の `rocm-windows` ジョブは Windows x64 ベータの gfx1100 だけを対象とする。次のコマンドで公開せずに再検証できる。

```bash
gh workflow run gpu-modules.yml --ref master -f platform=windows-x86_64 -f backend=rocm -f regular_release=cayenslate-beta -f publish=false
```

- [ビルド](../scripts/backends/build-windows-rocm.ps1) は [入力一覧](../scripts/backends/rocm-windows-packages.txt) の SHA-256 を検査し、ROCm 10.0.0 と AMD clang 23 の固定版でビルドする。ドライバーは試験用にだけ展開する。
- [梱包](../scripts/backends/pack-windows-rocm.py) は実験済みの MSVC 本体キーの構成（同系列のランナーイメージの更新を許容）と llama.cpp の版を照合し、完全な本体キー、通常版 ZIP の SHA-256、実際のモジュール側のコンパイラー、SDK、対象 GPU、コミットと実行 URL を記録する。配布時は同じ本体 ZIP であることを再確認する。
- 追加 DLL は `ggml-hip.dll` と下表の BLAS 関連 5 本。計算用データを含めたライセンス原文を `backends.d/hip/LICENSE-ROCm.txt` にまとめ、llama.cpp の原文も残す。モジュールと manifest を除く 256 件はパス昇順で「UTF-8 のパス、NUL、内容の SHA-256 バイナリ」を連結した SHA-256 で固定する（llama.cpp の原文のみ改行を LF に統一）。更新時は wheel の目録・静的依存・表示を照合してから `FIXED` を更新する。
- [読み込み試験](../scripts/backends/verify-windows-rocm.ps1) は新しい通常版に追加 ZIP を展開し、SDK を探索先から外してドライバー DLL の有無を比較する。配布ジョブはビルド済みの DLL を実行せず、ハッシュと manifest を再検査して ZIP を作り直す。ベータ参加者は [日英の案内](../CAYENSLATE_GPU_ADDONS.ja.md#windows-x64-での-rocm-試験) に従う。

### 初回の実験とローカルでの再現

[Windows での実験記録](https://github.com/koshian/cayenchat/blob/472de137e43a4c980613e5b1d712265a922389bc/spec/windows-gpu-addon-experiment-2027-01-01.md) と [実行した workflow](https://github.com/koshian/cayenchat/blob/10c9fa38565f4d4595f79e55c2e8dce9db8bbb1b/.github/workflows/gpu-modules.yml) を参照。実験ブランチはベータ ZIP のハッシュを固定しているため、更新されたベータでは止まる。再試験時は本体と依存ソースの組み合わせを先に確認する。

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

下表はランタイムを含めた [初回の試験](https://github.com/koshian/cayenchat/actions/runs/53110959030) の配置。ZIP は 258 ファイル、135,282,163 バイト。表記と manifest を足す前のサイズで、対象を増やすと変わる。新しい試験では実行ファイルの隣に置いた 3 本を ZIP から外した。

| 展開先 | 内容 |
|---|---|
| `backends.d/hip/` | AMD clang 23 製の `ggml-hip.dll` |
| `cayenslated.exe` の隣 | `amdhip64_7.dll`、`rocm_kpack.dll`、`amd_comgr.dll` |
| `backends/` | `hipblas.dll`、`rocblas.dll`、`rocsolver.dll`、`libhipblaslt.dll`、`origami.dll` |
| `backends/rocblas/library/`、`backends/hipblaslt/library/gfx1100/` | device wheel の対応する `bin/` 以下のデータ |
| `.kpack/` | `blas_lib_gfx1100.kpack` |

BLAS の DLL は `../.kpack/` を参照する。[配置比較](https://github.com/koshian/cayenchat/actions/runs/53109472449) では DLL を実行ファイルの隣に平置きすると 3 件とも取得に失敗し、上の配置で成功した。通常版の DLL 探索制限を維持する。実験では通常版の MSVC 製 `ggml.dll` が ROCm を登録できた。製品化には本体とモジュール側の clang、SDK、対象 GPU の組み合わせを検証する。MSVC のキーを流用して検査を通さない。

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

### Windows 版 HIP ランタイムの判断

**初回の 8 本をそのまま公開するのは保留。** [TheRock 10.0 のビルド定義](https://github.com/ROCm/TheRock/blob/16adc4d875fd4f65ea23c7c84e1c66706fde3047/core/CMakeLists.txt#L250-L264) は Windows の CLR で PAL を有効にし、`shared/amdgpu-windows-interop` を使う。[Windows 向けの説明](https://github.com/ROCm/TheRock/blob/16adc4d875fd4f65ea23c7c84e1c66706fde3047/docs/development/windows_support.md#L450-L473) でも `amdhip64_7.dll` のビルドに既製の静的ライブラリが必要とされている。

- 固定版の [interop の契約 2～4 節](https://github.com/ROCm/rocm-systems/blob/6b0e43f341195e203754e08f850e437ff2fc09f9/shared/amdgpu-windows-interop/LICENSE#L35-L74) は、AMD 製品向けの派生物について配布相手と契約条件を限定し、対象コードへの Free Software License の適用も制限している。CLR の MIT 表記だけでは、取得した DLL を公開 Releases で配布できる根拠にはならない。
- [HIP SDK インストーラーの契約](https://www.amd.com/content/dam/amd/en/documents/developer/hip-sdk-installer-license-agreement.pdf) も 2～4 節で利用者契約などを求める。これが TheRock の wheel に一律に適用されるとは判断していない。

### AMD ドライバーの HIP を使う実験

2027-01-02 の [Windows 試験](https://github.com/koshian/cayenchat/actions/runs/53274629988) では、上の 8 本のうち `amdhip64_7.dll`、`rocm_kpack.dll`、`amd_comgr.dll` を除外した。通常版 [9467aca1](https://github.com/koshian/cayenchat/commit/9467aca15b7c58bc3543d6c0d54e44b1c9dad669) に追加する試験 ZIP は 257 ファイル、87,258,796 バイト。ggml-hip、BLAS 関連 5 本、計算用データ、検証用 manifest、llama.cpp の表示を含む。配布用のライセンス表示は未完で、ZIP は公開していない。

- [Adrenalin 26.12.1](https://www.amd.com/en/resources/support-articles/release-notes/RN-RAD-WIN-26-12-1.html) の RDNA 向け `Display/WT6A_INF/amdocl/amdocl.inf`（32.0.32031.5009）は、HIP 7、KPack、`amd_comgr_3.dll` を `System32` に置く指定。対照の [Microsoft Update 配布版](https://www.catalog.update.microsoft.com/ScopedViewInline.aspx?updateid=a58dd61f-96dd-4191-99a0-2170da98e5a8)（32.0.21045.1000）には HIP 6 しかなく、必要な DLL が揃わない。対応する最低版は未確定。
- [検証コード](https://github.com/koshian/cayenchat/blob/7b451a71ce575bca69f2f1fe836ddc9b82448d61/scripts/backends/probe-driver.py) は、ビルド後に SDK を探索対象から外し、展開したドライバーの別ディレクトリから HIP 7 と KPack が読み込まれたことを確認した。通常版の ggml で ROCm（API 3）を登録し、rocBLAS、rocSOLVER、hipBLASLt の順に 1,656,312、130,272、24,864 バイトの計算用データを取得した。登録前に COMGR はロードされていない。実際の計算時に不要とは判断できない。
- [実験用 workflow](https://github.com/koshian/cayenchat/blob/7b451a71ce575bca69f2f1fe836ddc9b82448d61/.github/workflows/gpu-modules.yml) は本体 ZIP を SHA-256 で固定し、llama.cpp の版と登録を確認後、本体キーに対して AMD clang 23、ROCm 10.0.0、gfx1100 を記録した `test_only` の manifest を作成した。配布用の互換性判定は未実装。
- ZIP 再展開後の通常版 `cayenslated.exe --check-engine gpu` は、ドライバーなしで HIP の読み込みを拒否し、検証用に実行ファイルの隣にドライバー由来の 3 本を置くと `found no device` まで進んだ。取り除くと再び拒否し、いずれも終了コードは 0。CPU 指定では HIP のログは出なかった。ランナーに AMD GPU はなく、ドライバーのインストールも行っていない。

ベータ候補ではドライバー由来の DLL を含めず、残る DLL・ヘッダー・計算用データの配布条件と表示を確認する。SDK 未導入の実機では DLL を手で置かずに、実際のロード元が `System32` であること、GPU の列挙と翻訳、モジュール削除後の復旧を確認する。

## 実機確認と配布判断

### ベータ公開前

[ベータ更新処理](../scripts/release/publish-beta.sh) は、通常版を差し替える前に前回の Windows 追加分（ZIP と照合ファイル）を削除する。削除に失敗したら差し替えない。新しい ZIP と照合ファイルが揃うまでは通常版だけを使う。本体が同じコミットのままで、どちらの追加ファイルもなければ Cayenslate Beta の失敗ジョブを再実行できる。一方だけでも存在するときは上書きせず停止する。公開済みのファイルを確認してから対応する。

- 同じ本体とモジュールのコミット、互換性キー、対象 GPU（CUDA は実コードと PTX、ROCm は gfx1100）、依存 DLL、同梱原文、ファイル一覧と SHA-256 を確認する。通常版を新しいフォルダーに展開して組み立て、既存ファイルが変わっていないことを確認する。ドライバーなしの Windows で CPU 起動、GPU 列挙、依存 DLL 不足時の挙動と通常版への復旧を確認する。
- ベータでも配布条件は同じ。配布者が利用条件を満たせる構成だけを対象にし、リリースページには対象コミット、ファイル名とハッシュ、対象 GPU、ドライバーの目安、`build-only`（GPU 翻訳未検証）、導入・復旧・報告方法を書く。現在の Windows workflow は `publish=true` を拒否する。通常版の更新後に旧版の候補を再添付しない。

### ベータ参加者による翻訳テスト

実機での翻訳はベータ期間中に確認する。公開前の CI に翻訳成功を要求しない。空のフォルダーに同じ回の通常版を展開し、ハッシュ照合済みの追加 ZIP を同じ場所に展開する。設定とデーモン登録先は通常版と共有される。

1. SDK が入っていない PC で通常版と候補を比較する。毎回デーモンを止め、`.\cayenslated.exe --check-engine` と `.\cayenslated.exe --check-engine gpu` の結果を記録する。実機では GPU 名と `CUDA:` または `ROCm:` を確認する。
2. 通常版でローカルモデルをダウンロードし GPU を選んでおく。デーモンを止めた後、試験用本体のフォルダーで PowerShell を二つ開く。ベータ・正式版の通常の設定を使う。設定領域が異なる Test Build には適用しない。

```powershell
# 端末 A
.\cayenslated.exe --endpoint '\\.\pipe\cayenslated-v2' --models "$env:APPDATA\CayenChat\models"
```

```powershell
# 端末 B
'Hello, how are you?' | .\cayenslate.exe --from en --to ja
```

3. 端末 A の `GPU device` は選択時のログ。`translation runs on the CPU` が出たら CPU に切り替わっている。実際の翻訳結果と対象プロセスの GPU 使用状況を併せて確認する。再起動後も同じ入力を試す。OS、GPU、ドライバー、モデル、本体のコミット、試した ZIP の SHA-256、使用バックエンドを記録する。終了後は元の Cayenslate を起動して共有の登録先を戻す。
4. 報告には上記の環境、通常版と候補での結果、再起動後の結果を添える。パスのユーザー名や私信、API キーは含めない。試験用フォルダーを削除し、元の設定で通常版が使えることも確認する。GPU 翻訳に成功したと明記するのは、実際に使われたバックエンドを確認できた組み合わせに限る。
