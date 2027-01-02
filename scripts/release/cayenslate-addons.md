### Linux x86_64

本体は `-linux-x86_64.deb` で終わるファイルです。CPU・Vulkan には本体だけで十分です。
専用 GPU を試す場合だけ、同じページの Assets から追加で 1 つ選んでください。

Install the base package ending in `-linux-x86_64.deb` for CPU or Vulkan.
For a vendor backend, also install one matching add-on from this page.

| GPU | ファイル名の末尾 / Filename ending |
|---|---|
| NVIDIA CUDA | `-linux-x86_64-cuda.deb` |
| AMD ROCm/HIP | `-linux-x86_64-rocm.deb` |

**実機未確認 / Not tested on real GPUs (build-only).** 別途ドライバーとランタイムが必要です。
Assets にない追加分は準備中または今回提供できません。
Add-ons require the vendor driver and runtime. Missing add-ons are building or unavailable.
Check the matching `.deb.sha256` before installing.

### Windows x64 · AMD ROCm 10.0 (gfx1100, build-only)

Radeon RX 7900 XTX などの gfx1100 向けです。Adrenalin 26.12.1 の RDNA 版で試してください。
通常版 `cayenslate-windows-x86_64.zip` に、下の 2 ファイルが揃ってからハッシュを照合して追加します。
HIP SDK は不要です。GPU 翻訳は実機未確認です。GPU 名・ドライバーの版・使用バックエンドと結果をお知らせください。

For gfx1100 GPUs such as Radeon RX 7900 XTX, try the Adrenalin 26.12.1 RDNA driver.
Once both files appear, verify the checksum and extract the add-on over a fresh Windows x64 beta.
No HIP SDK is needed. GPU translation is unverified. Please report the GPU, driver, backend and translation result.

- `cayenslate-windows-x86_64-rocm.zip`
- `cayenslate-windows-x86_64-rocm.zip.sha256`
