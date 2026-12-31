## Cayenslate の GPU 追加パッケージ

通常版の Cayenslate に、ベンダー専用の GPU モジュールだけを足すパッケージです。通常版だけでも CPU と Vulkan で翻訳できます。専用モジュールが必要な場合にだけ入れてください。自動ではダウンロードも更新もされません。

### 対応状況

| 追加パッケージ | OS / CPU | GPU | 利用者が用意するもの | 実機確認 |
|---|---|---|---|---|
| `cayenslate-rocm`（AMD ROCm/HIP） | Linux x86_64（`.deb`） | gfx908、gfx90a、gfx942、gfx950、gfx1030、gfx1100、gfx1101、gfx1200、gfx1201（ROCm 7.2.4 の正式対応 GPU。Radeon 780M などの内蔵 GPU は含みません） | ROCm 7.2 系の runtime と amdgpu driver | **未確認**（ビルドと依存関係の検査のみ） |
| `cayenslate-cuda`（NVIDIA CUDA） | Linux x86_64（`.deb`） | GeForce RTX 20 / GTX 16 以降、T4、A100、H100 など（GTX 10 系や V100 以前は含みません） | NVIDIA driver 580.65.06 以降と CUDA 13 の runtime | **未確認**（ビルドと依存関係の検査のみ） |

Windows と macOS 向けの追加パッケージは公開していません。実際に公開しているものと対象 GPU は、各リリースの冒頭の表が正です。以下の `<backend>` は、`cayenslate-rocm` なら `rocm`、`cayenslate-cuda` なら `cuda` です。

### 公式の runtime

runtime と driver はパッケージに含まれません。

- **ROCm**: AMD の [ROCm 7.2.4 の導入手順](https://rocm.docs.amd.com/projects/install-on-linux/en/docs-7.2.4/) で amdgpu driver と ROCm を入れ、[導入後の手順](https://rocm.docs.amd.com/projects/install-on-linux/en/docs-7.2.4/install/post-install.html)どおり `/opt/rocm/lib` を `/etc/ld.so.conf.d/` に登録して `sudo ldconfig` を実行します。自分のユーザーが `render` と `video` のグループに入っていることも確かめます（入れた場合はログインし直します）。
- **CUDA**: NVIDIA の [CUDA 13.0 の導入手順](https://docs.nvidia.com/cuda/archive/13.0.0/cuda-installation-guide-linux/index.html)で driver と CUDA を入れます。必要な library は `libcudart.so.13`、`libcublas.so.13`、`libcublasLt.so.13` です。

### 選ぶファイルと照合

リリースは[一覧](https://github.com/koshian/cayenchat/releases?q=cayenslate-addon)にあり、`cayenslate-addon-<backend>-<対象の本体>-<番号>` という名前です。

1. リリース冒頭の表の「対象の本体」が自分の Cayenslate と同じものを選び、そこに書かれた確認コマンド（`jq` が必要）で `match` と出ることを確かめます。出なければ、そのパッケージを入れても読み込まれません。
2. そのリリースの `cayenslate-<backend>_<版>_amd64.deb` と `SHA256SUMS` をダウンロードし、同じディレクトリで照合します。

```sh
sha256sum --ignore-missing -c SHA256SUMS
```

`SHA256SUMS` で分かるのはファイルの破損だけで、出所は保証しません。必ずこのリポジトリの Releases から取得してください。

### 導入

```sh
sudo apt install ./cayenslate-<backend>_<版>_amd64.deb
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

追加パッケージは、作った対象の本体と完全に一致する場合にだけ読み込まれます。`cayenslate` を更新して一致しなくなった追加分は無視され、通常版の CPU・Vulkan で翻訳します。更新後は確認コマンドを実行し直し、合うリリースの追加パッケージを `sudo apt install ./<新しいファイル>` で入れ替えてください。合うものがまだなければ、そのままにするか削除します。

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
