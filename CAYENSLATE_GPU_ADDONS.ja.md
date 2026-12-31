## Cayenslate の GPU 追加パッケージ

通常版の Cayenslate に、ベンダー専用の GPU モジュールだけを足すパッケージです。通常版だけでも CPU と Vulkan で翻訳できます。専用モジュールが必要な場合にだけ入れてください。自動ではダウンロードも更新もされません。

### 対応状況

| 追加パッケージ | OS / CPU | GPU | 利用者が用意するもの | 実機確認 |
|---|---|---|---|---|
| `cayenslate-rocm`（AMD ROCm/HIP） | Linux x86_64（`.deb`） | gfx908、gfx90a、gfx942、gfx950、gfx1030、gfx1100、gfx1101、gfx1200、gfx1201（ROCm 7.2.4 の正式対応 GPU。Radeon 780M などの内蔵 GPU は含みません） | ROCm 7.2 系の runtime と amdgpu driver | **未確認**（ビルドと依存関係の検査のみ） |
| NVIDIA CUDA | 配布していません | | | |

Windows と macOS 向けの追加パッケージはありません。実際に公開しているものと対象 GPU は、各リリースの冒頭の表が正です。

### 公式の runtime

AMD の [ROCm 7.2.4 の導入手順](https://rocm.docs.amd.com/projects/install-on-linux/en/docs-7.2.4/) で amdgpu driver と ROCm を入れ、[導入後の手順](https://rocm.docs.amd.com/projects/install-on-linux/en/docs-7.2.4/install/post-install.html)どおり `/opt/rocm/lib` を `/etc/ld.so.conf.d/` に登録して `sudo ldconfig` を実行します。自分のユーザーが `render` と `video` のグループに入っていることも確かめます（入れた場合はログインし直します）。runtime と driver はパッケージに含まれません。

### 選ぶファイルと照合

リリースは[一覧](https://github.com/koshian/cayenchat/releases?q=cayenslate-addon)にあり、`cayenslate-addon-rocm-<対象の本体>-<番号>` という名前です。

1. リリース冒頭の表の「対象の本体」が自分の Cayenslate と同じものを選び、そこに書かれた確認コマンド（`jq` が必要）で `match` と出ることを確かめます。出なければ、そのパッケージを入れても読み込まれません。
2. そのリリースの `cayenslate-rocm_<版>_amd64.deb` と `SHA256SUMS` をダウンロードし、同じディレクトリで照合します。

```sh
sha256sum --ignore-missing -c SHA256SUMS
```

`SHA256SUMS` で分かるのはファイルの破損だけで、出所は保証しません。必ずこのリポジトリの Releases から取得してください。

### 導入

```sh
sudo apt install ./cayenslate-rocm_<版>_amd64.deb
```

`/usr/lib/cayenslate/backends.d/hip/` に root 所有の読み取り専用ファイル（モジュール、`manifest.json`、ライセンス表示）が入ります。通常版のファイルは書き換えません。手で別の場所に置いたものは読み込まれません。

続いて、動いている翻訳デーモンを止めます（次の翻訳で起動し直します）。Cayenslate の画面も一度終了してください。

```sh
pkill -x cayenslated
```

### 動作確認

```sh
/usr/lib/cayenslate/cayenslated --check-engine gpu
```

`ROCm:` で始まる行が出れば、モジュールが読み込まれて GPU が見つかっています。出ない場合は、同時に表示される理由（本体との不一致、runtime が足りない、device がない）を確かめてください。この行は翻訳の成功を意味しないので、続けて短い文を翻訳します。Cayenslate の設定でデバイスを「GPU」にし、モデルをダウンロード済みにしてから実行します。

```sh
echo 'Hello, how are you?' | cayenslate --from en --to ja
```

翻訳ウィンドウから翻訳した場合は、設定のデバイス欄で、実際に GPU と CPU のどちらで動いたかを確認できます。GPU で失敗すると CPU で翻訳するので、翻訳できただけでは GPU が使われたとは限りません。

### 更新と互換性

追加パッケージは、作った対象の本体と完全に一致する場合にだけ読み込まれます。`cayenslate` を更新して一致しなくなった追加分は無視され、通常版の CPU・Vulkan で翻訳します。更新後は確認コマンドを実行し直し、合うリリースの追加パッケージを `sudo apt install ./<新しいファイル>` で入れ替えてください。合うものがまだなければ、そのままにするか削除します。

### 削除と復旧

```sh
sudo apt remove cayenslate-rocm
pkill -x cayenslated
```

追加分だけが消え、通常版はそのまま残ります。追加分を入れてから翻訳できなくなった場合も、この手順で元に戻ります。それでも直らなければ、設定のデバイスを CPU にしてください。`cayenslate` 本体を削除すると、追加パッケージも一緒に削除されます。
