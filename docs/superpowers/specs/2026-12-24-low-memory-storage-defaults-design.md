# Low-memory storage defaults

## Intent

Give Android adapters a conservative core policy for cache and write staging on weak phones such as the Galaxy A02, while preserving current desktop defaults.

## Scope

- Core accepts installed RAM and current free storage as a resource snapshot.
- Core derives the per-volume cache limit, RAM staging limit, upload part size, and remote concurrency.
- A reusable profile shares one RAM budget across the volume configs it applies to.
- Existing `VolumeConfig::default()` behavior remains unchanged.

The platform adapter remains responsible for measuring resources. OS probing, dynamic monitoring, and Android app wiring are outside this core task.

## Approaches

- Probe operating-system memory and storage inside core: rejected because core currently receives OS services from callers and remains platform portable.
- Pass a resource snapshot to a pure core policy: selected because it keeps platform access in the adapter and makes the calculation deterministic in tests.
- Change `VolumeConfig::default()` for every platform: rejected because it would change desktop behavior.

## Policy

Use these worker-selected bounds, with binary byte units:

- `cache_limit = min(free_storage / 4, 2 GiB)`.
- `staging_limit = min(total_memory / 16, free_storage / 32, 128 MiB)`.
- `part_size = min(8 MiB, max(1 MiB, staging_limit / 8))`.
- `max_remote_concurrency = min(4, max(1, staging_limit / (part_size * 4)))`.

Apply the profile by enabling memory staging and setting those four values on a caller-created `VolumeConfig`. Share the profile's `RamBudget` across all configs created for that device. Very small or zero resource readings reduce cache and staging budgets safely; uploaded parts remain streamed and dirty data remains protected by the existing core rules.

## Validation

Add integration tests for the Galaxy A02 class inputs, reduced-resource inputs, shared RAM-budget behavior, and unchanged desktop defaults. Run each regression through RED then GREEN, followed by the applicable workspace gates before the authorized branch push.
