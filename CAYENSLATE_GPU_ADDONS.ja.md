## Cayenslate の GPU 追加パッケージ

通常版の Cayenslate に、ベンダー専用の GPU モジュールだけを足すパッケージです。通常版だけでも CPU と Vulkan で翻訳できます。専用モジュールが必要な場合にだけ入れてください。自動ではダウンロードも更新もされません。

### 対応状況

| 追加パッケージ | OS / CPU | GPU | 利用者が用意するもの | 実機確認 |
|---|---|---|---|---|
| `cayenslate-rocm`（AMD ROCm/HIP） | Linux x86_64（`.deb`） | gfx908、gfx90a、gfx942、gfx950、gfx1030、gfx1100、gfx1101、gfx1200、gfx1201（ROCm 7.2.4 の正式対応 GPU。Radeon 780M などの内蔵 GPU は含みません） | ROCm 7.2 系の runtime と amdgpu driver | **未確認**（ビルドと依存関係の検査のみ） |
| `cayenslate-cuda`（NVIDIA CUDA） | Linux x86_64（`.deb`） | GeForce RTX 20 / GTX 16 以降、T4、A100、H100 など（GTX 10 系や V100 以前は含みません） | NVIDIA driver 580.65.06 以降と CUDA 13 の runtime | **未確認**（ビルドと依存関係の検査のみ） |

Windows x64 の通常版は Vulkan を使えます。ベータでは [AMD ROCm](#windows-x64-での-rocm-試験) と [NVIDIA CUDA](#windows-x64-での-cuda-試験) を追加できます。Windows ARM64 と macOS 用の追加パッケージはありません。

以下は Linux 用です。`<backend>` は AMD なら `rocm`、NVIDIA なら `cuda` です。

### 公式の runtime

runtime と driver はパッケージに含まれません。

- **ROCm**: AMD の [ROCm 7.2.4 の導入手順](https://rocm.docs.amd.com/projects/install-on-linux/en/docs-7.2.4/) で amdgpu driver と ROCm を入れ、[導入後の手順](https://rocm.docs.amd.com/projects/install-on-linux/en/docs-7.2.4/install/post-install.html)どおり `/opt/rocm/lib` を `/etc/ld.so.conf.d/` に登録して `sudo ldconfig` を実行します。自分のユーザーが `render` と `video` のグループに入っていることも確かめます（入れた場合はログインし直します）。
- **CUDA**: NVIDIA の [CUDA 13.0 の導入手順](https://docs.nvidia.com/cuda/archive/13.0.0/cuda-installation-guide-linux/index.html)で driver と CUDA を入れます。必要な library は `libcudart.so.13`、`libcublas.so.13`、`libcublasLt.so.13` です。

### 選ぶファイルと照合

[正式版・RC](https://github.com/koshian/cayenchat/releases?q=cayenslate-v) または[ベータ版](https://github.com/koshian/cayenchat/releases/tag/cayenslate-beta)の **同じページの Assets** から選びます。

1. まず `-linux-x86_64.deb` で終わる本体をインストールします。
2. `-linux-x86_64-cuda.deb` または `-linux-x86_64-rocm.deb` と、そのファイル名に `.sha256` を付けた照合ファイルを取得します。まだ揃っていなければ、本体の CPU・Vulkan を利用してください。
3. 以下はベータ版の CUDA の例です。正式版・RC ではバージョンが入った実際のファイル名を使います。

```sh
sha256sum -c cayenslate-linux-x86_64-cuda.deb.sha256
```

ハッシュは破損の確認に使います。必ずこのリポジトリの Releases から取得してください。個別の試験配布（`cayenslate-addon-*`）では、そのページの対象本体と `match` を確認し、掲載されたファイル名と `sha256sum --ignore-missing -c SHA256SUMS` を使います。

### 導入

```sh
sudo apt install ./cayenslate-linux-x86_64-cuda.deb
```

`/usr/lib/cayenslate/backends.d/` の下（ROCm は `hip/`、CUDA は `cuda/`）に root 所有の読み取り専用ファイル（モジュール、`manifest.json`、ライセンス表示）が入ります。通常版のファイルは書き換えません。手で別の場所に置いたものは読み込まれません。

続いて、動いている翻訳デーモンを止めます（次の翻訳で起動し直します）。Cayenslate の画面も一度終了してください。

```sh
pkill -x cayenslated
```

### 動作確認

```sh
/usr/lib/cayenslate/cayenslated --check-engine gpu
```

`ROCm:`（CUDA は `CUDA:`）で始まる行が出れば、モジュールが読み込まれて GPU が見つかっています。出ない場合は、同時に表示される理由（本体との不一致、runtime が足りない、device がない）を確かめてください。この行は翻訳の成功を意味しないので、続けて短い文を翻訳します。Cayenslate の設定でデバイスを「GPU」にし、モデルをダウンロード済みにしてから実行します。

```sh
echo 'Hello, how are you?' | cayenslate --from en --to ja
```

翻訳ウィンドウから翻訳した場合は、設定のデバイス欄で、実際に GPU と CPU のどちらで動いたかを確認できます。GPU で失敗すると CPU で翻訳するので、翻訳できただけでは GPU が使われたとは限りません。

### 更新と互換性

正式版・RC では毎回、同じページから追加分も更新してください。ベータ版では互換性キーが一致する追加分を再利用します。追加分の SHA-256 が変わらなければ再インストールは不要です。本体と互換性がなくなった追加分は無視され、通常版の CPU・Vulkan で翻訳します。

本体や追加パッケージを更新したら、古いモジュールを読み込んだままのデーモンを止めてから、もう一度[動作確認](#動作確認)をします。

```sh
pkill -x cayenslated
```

### 削除と復旧

```sh
sudo apt remove cayenslate-<backend>
pkill -x cayenslated
```

追加分だけが消え、通常版はそのまま残ります。追加分を入れてから翻訳できなくなった場合も、この手順で元に戻ります。それでも直らなければ、設定のデバイスを CPU にしてください。`cayenslate` 本体を削除すると、追加パッケージも一緒に削除されます。

### Windows x64 での ROCm 試験

対象は gfx1100（Radeon RX 7900 XTX など）です。[Adrenalin 26.12.1](https://www.amd.com/en/resources/support-articles/release-notes/RN-RAD-WIN-26-12-1.html) の RDNA 版に含まれる HIP 7 と KPack を使います。HIP SDK のインストールや DLL の手動コピーは不要です。GPU 翻訳は実機未確認です。

下の共通手順で `rocm` を選びます。展開後に `test\.kpack\blas_lib_gfx1100.kpack` があること、`ROCm:` と GPU 名が出ることを確認してください。ライセンス原文は `backends.d\hip\` にあります。

### Windows x64 での CUDA 試験

試験前に [NVIDIA 製コンポーネントの利用条件](scripts/release/CUDA-NOTICE.txt) を確認してください。展開後の `CUDA-NOTICE.txt` にライセンス原文の場所と、この版のソースへのリンクがあります。

通常版が動く PC と対象 GPU（SM 75、80、86、89、90、120a、PTX 90）、対応する NVIDIA ドライバー（R620 以降を推奨）が必要です。追加 ZIP は cuBLAS を含むので、CUDA Toolkit の導入や PATH の変更は不要です。実機での GPU 翻訳は未確認です。

### Windows x64 の共通手順

[ベータの Assets](https://github.com/koshian/cayenchat/releases/tag/cayenslate-beta) から次の 3 ファイルを同じ回のものとして取得します。追加分は通常版の公開後に作られます。揃っていない場合は通常版だけで CPU・Vulkan を使い、過去の回の ZIP は混ぜないでください。自分で作る場合は[ビルド手順](spec/windows-gpu-addons.md)を参照してください。

- 通常版 `cayenslate-windows-x86_64.zip`
- 追加分 `cayenslate-windows-x86_64-rocm.zip` または `cayenslate-windows-x86_64-cuda.zip` のどちらか一方
- 選んだ追加 ZIP の末尾に `.sha256` が付いた照合ファイル

1. CayenChat と Cayenslate を閉じます。タスク マネージャーで `cayenslated.exe` が残っていれば、ファイルの場所を確認し、翻訳が終わってから終了します。
2. ビルド対象と同じ通常版 ZIP を空の `test` フォルダーに展開し、`test\cayenslated.exe` があることを確認します。使用中のインストール先はそのまま残します。
3. `test` の親フォルダーに追加 ZIP と照合ファイルを置き、PowerShell で実行します。ハッシュは破損の検出用です。

```powershell
$backend = "rocm"  # NVIDIA の場合は "cuda"
$zip = ".\cayenslate-windows-x86_64-$backend.zip"
$hash = ((Get-Content -Raw "$zip.sha256") -split '\s+')[0]
if ($hash -notmatch '^[a-f0-9]{64}$' -or (Get-FileHash $zip).Hash -ne $hash) { throw 'SHA-256 mismatch' }
Expand-Archive -LiteralPath $zip -DestinationPath .\test
.\test\cayenslated.exe --check-engine gpu
```

`ROCm:` または `CUDA:` と GPU 名が出たら、`test\cayenslate-gui.exe` を起動し、ダウンロード済みのローカルモデルと GPU を指定して短文を翻訳します。デバイスの列挙だけでは翻訳の成否は分かりません。翻訳できても CPU や Vulkan が使われることがあるので、[実機確認の手順](spec/windows-gpu-addons.md#実機確認と配布判断)で使用先を確認してください。

読み込めない場合は本体の版を確認します。AMD ではドライバーの版と `.kpack`、NVIDIA では `cayenslated.exe` の隣に cuBLAS の DLL が 2 本あることを確認します。

**試験後は元の Cayenslate を一度起動してください。** 別フォルダーでも設定と CayenChat 向けのデーモン登録先は共有されます。設定を戻し、上記の手順で終了して試験用フォルダーだけを削除します。元の Cayenslate を起動すると登録先が戻ります。更新時も空のフォルダーから始めます。
