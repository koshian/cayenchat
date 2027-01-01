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
Assets にない追加分は準備中または今回提供できません。Windows 用の追加分はありません。
Add-ons require the vendor driver and runtime. Missing add-ons are building or unavailable.
Check the matching `.deb.sha256` before installing.
