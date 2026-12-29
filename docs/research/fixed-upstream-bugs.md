# Bugs fixed upstream in 2025 and 2026

The bugs that Firecracker and Cloud Hypervisor fixed from January 2025 to December 2026, and the
Kiln test that covers each. The sources are the "Fixed" sections of Firecracker's changelog, from
1.11.0 to 1.19.0, and the security and bug fixes in Cloud Hypervisor's release notes, from v44.0 to
v55.0.

`FC 6256` is issue or pull request 6256 of [Firecracker][fc], and `CH 9007` is that of
[Cloud Hypervisor][ch]. A name in code font in the last column is a test. `cargo xtask check` fails
if a test of that name does not exist. A row without a test says why the bug cannot occur.

[fc]: https://github.com/firecracker-microvm/firecracker/issues
[ch]: https://github.com/cloud-hypervisor/cloud-hypervisor/issues

## Bugs found in Kiln

The review found five bugs in Kiln. All of them are fixed:

| Upstream | Bug in Kiln | Test |
|---|---|---|
| CH 9007 | The balloon ignored all pages after the first 256 of a request. Windows sends longer requests. | `a_request_can_exceed_the_page_count_of_linux` |
| CH 9011 | The ISR status register did not report configuration changes. | `the_isr_status_reports_configuration_changes_until_read` |
| CH 8325, CH 8733, CH 9203 | Two processes that replaced the same abandoned socket could remove each other's new socket. | `a_socket_that_was_replaced_is_not_removed`, `an_abandoned_socket_has_one_successor` |
| None | A process that listened on a socket but accepted no connections blocked the start of another. | `a_process_that_accepts_nothing_is_not_waited_for` |
| FC 5447, CH 7534 | A guest saw the AMX instructions without the register state that they need. | `amx_needs_the_state_of_its_registers` |

Kiln is not affected by the slow registration of memory slots on Linux 6.18 and later (FC 6388).
Firecracker measured 20 ms to 30 ms for a slot that is registered after a vCPU. The cause is the
registration of a device on a KVM bus, after which the next change of a memory slot waits for an
SRCU grace period. Each value is the median of 60 registrations on x86-64, on the lab host and in a
VM on it:

| Registration of 64 MiB | Linux 6.12.122 | Linux 6.18.53, nested |
|---|---|---|
| Before the first vCPU | 0.08 ms | 0.09 ms |
| After the first vCPU | 0.12 ms | 0.11 ms |
| After a doorbell (`KVM_IOEVENTFD`) | 0.06 ms | 7.11 ms |

- On x86-64, Kiln registers all memory slots of a new or restored VM before the first doorbell.
- On aarch64, 25 new and 25 restored VMs had medians of up to 0.05 ms per slot on Linux 6.12.122,
  and of up to 0.07 ms on Linux 7.3.8. Both kernels ran in a VM on an Apple M4.

## Host problems outside Kiln

**Guests hang on a Mac with Linux 6.18.15 or 7.3.8 as the nested host.** The Linux VM ran in
Virtualization.framework of macOS 26.5.1 on an Apple M4. With Linux 7.3.8, about half of the Kiln
guests hung during the boot. QEMU 10.0.13 is affected too: 7 of 36 guests with virtio devices hung.
A hung vCPU repeats one store instruction, and the trace events of KVM show no fault for it. With
Linux 6.18.15, 14 tests of Kiln exceeded their time limits in a run of all tests. The five of them
that report the CPU time of their vCPU show that it ran without a pause. The cause is not known.

- With Linux 6.12.122 as the nested host, all tests of Kiln pass on the same Mac.
- The parameter `kvm-arm.vgic_v3_group1_trap=1` does not help. It is the workaround for a different
  bug of nested virtualization on macOS, which affects Linux 6.19 and later and is fixed in macOS
  27.2.
- Linux 7.3 on an aarch64 host without nested virtualization is not tested.

## Virtio transport and queues

| Upstream | Fixed bug | Kiln |
|---|---|---|
| FC 5818, CH 9099 | Driver could configure queues in the wrong device status | `unsupported_feature_selections_are_rejected`, `random_accesses_never_break_the_transport` |
| CH 9324 | Feature writes were accepted after `FEATURES_OK` | `unsupported_feature_selections_are_rejected` |
| CH 9384 | Device kept features that the driver no longer accepted after a reset | `a_driver_can_accept_fewer_features_after_a_reset` |
| CH 9417 | Snapshot left out a configuration change that the driver had not seen | `a_restored_guest_is_notified_of_a_new_disk_size` |
| CH 9361 | Guest hung when it wrote `DRIVER_OK` through configuration space | `a_device_starts_through_the_configuration_window` |
| CH 9088, CH 8272, CH 8238 | Configuration access capability ignored its offset and length | `the_configuration_window_accesses_the_registers` |
| CH 9308, CH 7881, CH 7397 | Pause hung or raced with the device threads | `a_pause_can_be_cancelled`, `a_pause_completes_a_reset`, `a_task_stops_once_nothing_is_in_flight` |
| CH 8295 | Failed activation of a device deadlocked the guest | `an_invalid_queue_size_sets_needs_reset` |
| CH 8626, CH 8702 | Queue positions were lost on resume, and an unused queue broke a restore | `a_restored_device_continues_at_the_saved_position` |
| CH 8128, CH 8186, CH 8232 | Invalid descriptors caused panics or ended a worker thread | `invalid_chains_are_refused`, `random_queue_contents_yield_only_valid_chains` |
| CH 7918 | Out-of-range queue index caused a panic | `random_accesses_never_break_the_transport` |
| CH 7805, CH 8066 | Configuration layouts deviated from the specification | `capabilities_describe_the_register_layout` |
| CH 9136 | `VIRTIO_F_ACCESS_PLATFORM` was optional for the driver | Kiln has no virtual IOMMU and does not offer the feature. |

## PCI and interrupts

| Upstream | Fixed bug | Kiln |
|---|---|---|
| CH 9396, CH 7956 | Byte and dword writes to the MSI-X message control were lost | `msix_can_be_enabled_with_any_access_width` |
| CH 9058 | Pending bits of vectors 31 to 63 were wrong | `a_masked_vector_is_pending_until_it_is_unmasked` |
| CH 8417 | Invalid accesses to the MSI-X table caused a panic | `only_whole_registers_can_be_used` |
| CH 8598 | Masked BAR size probe was not recognised (OpenBSD) | `a_guest_can_size_and_move_the_bar` |
| CH 9389, CH 8205 | BARs were not aligned to their size | `registers_are_where_the_guest_puts_them` |
| CH 9087, CH 7950, CH 9419, CH 9440, CH 9428, CH 7063 | BAR relocation was triggered in error, failed without a rollback, or ignored the memory enable bit | `doorbells_follow_the_bar`, `registers_are_where_the_guest_puts_them` |
| CH 8817, CH 8237, CH 8506 | Reads without a device returned stale data, and invalid sizes caused a panic | `where_no_device_is_all_bits_are_set`, `accesses_outside_ram_are_forwarded_to_devices` |
| CH 8818 | 16-bit writes to the PCI address port were lost | Kiln has no configuration ports. Guests use ECAM. |
| CH 8980 | PCI I/O window overlapped the serial port | Kiln has no PCI I/O window. |
| CH 8377, CH 7992, CH 8310 | PCI segment IDs were wrong | Kiln has one PCI segment. |

## Block devices

| Upstream | Fixed bug | Kiln |
|---|---|---|
| CH 8220 (CVE-2026-45782, GHSA-f47p-p25q-83rh) | A descriptor chain made available twice caused a use-after-free: in-flight requests were identified by the head of their chain | `a_chain_can_be_available_twice`. Each request has a slot of its own, and the kernel returns the index of the slot. |
| FC 6278, CH 8356 | Reset or pause did not wait for all requests in flight | `a_device_stops_when_no_request_is_in_flight`, `a_vm_with_busy_devices_can_be_paused_and_saved` |
| FC 5260 | A slow disk starved all other devices | `a_busy_task_lets_others_run`, `a_vm_continues_if_its_storage_does_not_respond_in_time` |
| CH 9184, CH 9268, CH 9255 | Invalid headers and short completions were not reported as errors | `invalid_requests_fail`, `a_chain_without_space_for_a_status_breaks_the_device` |
| CH 9231 | Failed `fsync` of a writethrough write was ignored | `a_driver_without_flush_receives_durable_writes`. Kiln writes with `RWF_DSYNC`, so one operation has one result. |
| CH 9197 | Several robustness fixes | Fuzz targets `block` and `network` |
| CH 7705, CH 7706, CH 7546 | Read-only disk accepted writes, or refused a flush or a request for its ID | `a_read_only_disk_is_not_written`, `the_guest_reads_the_configuration_and_the_serial_number` |
| CH 9164, CH 7124 | Serial number was not padded, or was too long | `the_guest_reads_the_configuration_and_the_serial_number` |
| CH 7948 | Resize of a disk failed | `a_disk_grows_and_shrinks_under_a_guest` |
| CH 9129 | io_uring instances allowed unneeded operations | `a_ring_accepts_only_permitted_operations` |
| CH 8402 | `EINTR` broke the lock of a disk | `a_writable_disk_has_one_user`. The lock call does not block, so no signal interrupts it. |
| FC 6512 | io_uring errors were logged with the wrong sign | `take_completed` in `crates/kiln-block/src/ring.rs` negates the result. |
| FC 6289 | `lseek` before each access serialised VMs that share a block device | Kiln uses positional reads and writes only. |
| CH 7949 | Writeback mode did not follow the negotiated features | Kiln does not offer `VIRTIO_BLK_F_CONFIG_WCE`. |
| CH 8245 | Write-zeroes was missing or wrong with a backing file | `zeros_on_an_overlay_hide_the_base`, `a_disk_is_an_array_of_sectors` |
| CH 8388 | Sector arithmetic of write-zeroes overflowed | `invalid_segments_change_nothing` |
| CH 8604, CH 7757 | Support for write-zeroes was detected wrongly, for example on a tmpfs | `zeros_that_keep_their_storage_depend_on_the_file_system`. Kiln has no detection. Each request reports missing support. |
| CH 8673, CH 8335, CH 8012, CH 8051, CH 7767 | `O_DIRECT` accesses were misaligned | Kiln has no `O_DIRECT` mode. |
| CH 7685, CH 7728, CH 8218 (GHSA-jmr4-g2hv-mjj6) | A guest could change the detected format of its image, and so read host files | Kiln detects no formats. A disk is raw unless the spec names another format, and an overlay is named as such in the spec. `a_file_that_is_no_overlay_is_left_alone`, `only_named_files_are_used` |

## Disk image formats

Kiln only reads these formats, so the bugs in the code for writes do not apply: CH 8624, CH 8637,
CH 8748, CH 8721, CH 8597, CH 8951, CH 8952, CH 8647, CH 8607, CH 8719, CH 9192 and CH 9441.

| Upstream | Bug | Kiln |
|---|---|---|
| CH 9073, CH 9097, CH 9172, CH 9249, CH 8679, CH 8799 | Invalid or malicious images caused panics, overflows or large allocations | `invalid_headers_are_refused`, `invalid_tables_are_refused`, `a_level_1_table_cannot_repeat_tables_without_a_limit`, `invalid_vmdk_extents_are_refused`, and the fuzz targets `qcow2`, `vhd`, `vhdx` and `vmdk` |
| CH 9148, CH 9157, CH 9185, CH 9198, CH 8529, CH 6890, CH 6899 | Entries of the block table of a VHDX image were not validated | `invalid_vhdx_blocks_are_refused`, `invalid_vhdx_properties_are_refused`, and the fuzz target `vhdx` |
| CH 9199 | VHDX image with an active log was accepted | `unsupported_vhdx_images_are_named` |
| CH 9328 | VHDX disk beyond 4 GiB had wrong content | `a_vhdx_disk_can_exceed_4_gib` |
| CH 8565 | VHDX disk with sectors of 4 KiB was handled wrongly | `unsupported_vhdx_images_are_named` |
| CH 8483 | Regions of a VHDX image could overlap | `vhdx_regions_cannot_overlap` |
| CH 7746 | Several queues corrupted a VHDX image | Kiln does not write to the image, and the map does not change after the start. |
| CH 9170, CH 9159 | Encrypted images, and writable images with internal snapshots, were accepted | `unsupported_features_are_named`. Kiln ignores internal snapshots, which do not affect the current state: `qcow2_chains_of_qemu_are_read`. |
| CH 9162 | Punched clusters showed the backing file instead of zeros | `zero_clusters_hide_the_backing_file`, `a_preallocated_cluster_with_zeros_has_no_data` |
| CH 8196 | Relative path of a backing file was resolved incorrectly | `only_named_files_are_used`. Kiln ignores the directory in the image. |
| CH 7744, CH 8061 | Several queues shared the state of an image without synchronisation, or decompressed under a lock | The map does not change after the start, and each queue has its own cache: `every_method_reads_a_qcow2_image`. |
| CH 7526, CH 7528, CH 7537, CH 7549 | Several errors in the lookup of clusters | `a_chain_has_the_content_of_its_images` |

## Network and metadata service

| Upstream | Fixed bug | Kiln |
|---|---|---|
| CH 8723 | An `EIO` of the tap device ended the VM | `a_frame_that_cannot_be_sent_is_lost` |
| CH 9147, CH 9155 | Receive descriptors were not validated | `a_chain_without_room_for_a_header_breaks_the_device` |
| CH 8772 | Tap queues were attached that the driver did not use | Kiln has one queue pair per device. |
| CH 9323, CH 9327 | A guest used offloads that the configuration had disabled | Kiln has no setting that disables an offload. The tap device validates each header. |
| CH 9436 | Announcement after a restore was sent on every queue | `an_announcement_is_an_arp_request` |
| CH 8605, CH 9413, CH 9093 | Restore or confinement failed for some tap devices | Kiln does not configure a tap device that it did not create. `a_vm_uses_passed_files`, `a_parent_and_its_children_use_the_network_at_the_same_time` |
| CH 7579 | MAC address with a `+` was accepted | `what_no_card_can_have_is_refused` |
| FC 6331 | Retransmission of a metadata response failed | `a_segment_that_is_lost_is_sent_again`, `an_answer_arrives_whole` |
| FC 6445 | Bytes after a refused metadata request were parsed as another request | `what_follows_a_refused_request_is_not_a_request` |
| FC 5739 | Length of the TCP options was not validated | `a_size_is_found_among_options`, `no_frame_can_harm` |
| FC 5290 | `x-forwarded-for` in lower case was accepted | `a_token_must_be_asked_for_in_the_right_way` |
| FC 5226, FC 5328 | `Content-Type` was wrong, and the token response had no lifetime | `a_guest_with_a_token_reads_values` |

## vsock

| Upstream | Fixed bug | Kiln |
|---|---|---|
| FC 6315, CH 8612 | A guest connected with the port of another connection, or released it | `the_guest_cannot_connect_as_a_host_program`, `arbitrary_packets_do_not_affect_other_connections` |
| FC 6208 | Full accept queue of a host program blocked the VMM | `a_host_program_that_does_not_accept_blocks_no_others` |
| FC 6256 | Host connections without a request accumulated without limit | They count towards the limit of 1,024 connections per device. The socket belongs to the user of the VMM, so another tenant cannot use them up. |
| FC 6100, FC 5882 | Transport reset blocked connections after a pause, or came after new data | `connections_survive_a_pause`, `a_restored_guest_receives_the_reset_event_after_a_pause`, `a_restored_guest_receives_a_reset_event` |
| FC 5958 | Packet in flight during a snapshot was not sent after the restore | `no_notification_is_lost_between_driver_and_device`, `a_vm_with_busy_devices_can_be_paused_and_saved` |
| FC 5688, CH 9318 | Restored VM reused the ports of old connections | `a_late_packet_of_a_saved_guest_does_not_end_a_new_connection` |
| FC 6031, FC 6041, FC 6077 | Event thread was busy while the guest had no buffers | `the_device_respects_the_credit_of_the_guest` |
| FC 5485 | Error in a later buffer duplicated data | `large_transfers_work_in_both_directions` |
| CH 7530 | Header was read from guest memory twice | `Connections::take_packet` copies the header once. |
| CH 7680 | Packet in several buffers was handled incorrectly | `content_is_copied_across_buffers` |
| CH 8692 | Reset was answered with a reset | `invalid_packets_are_ignored_or_reported` |
| CH 8372 | Half-closed connection lost data | `a_host_program_can_receive_after_its_own_shutdown`, `guest_data_arrives_after_the_guest_closed_the_connection` |
| CH 7310, CH 7195 | Invalid or partial requests of a host program caused a crash, or were lost | `only_a_line_with_a_port_is_valid`, `data_after_the_line_remains_in_the_socket` |

## Memory, balloon and memory hotplug

| Upstream | Fixed bug | Kiln |
|---|---|---|
| CH 8098 | Reported range was not limited to guest memory | `reported_pages_are_discarded`, `a_buffer_outside_ram_stops_the_driver` |
| CH 7903, CH 8116 | Balloon size of the guest or the user was not validated | `a_driver_receives_the_target_size_and_reports_its_own`, `a_balloon_reaches_its_target_size` |
| FC 5794 | Long statistics buffer stalled the VMM | `statistics_are_requested_from_the_driver_on_demand`. The device reads at most 64 entries. |
| CH 8909 | Balloon did not free private file-backed memory | `a_forgotten_page_has_the_content_of_the_file` |
| FC 5021 | Memory server was not told of freed memory | `a_discarded_page_is_loaded_again` |
| FC 5762 | One request for random numbers could allocate too much memory | `a_request_gets_a_page_at_most_and_none_if_it_is_empty` |
| CH 9425, CH 9339 | Snapshot left out memory or vCPUs that were added at run time | `a_restored_guest_has_its_hotplug_memory` |
| FC 6174 | Unplugged memory stayed accessible after a restore, and every unplug request discarded the whole range | `a_restored_guest_has_its_hotplug_memory`, `a_guest_can_access_only_plugged_blocks` |
| FC 5793, FC 6176 | Block state and KVM memory slots differed | `a_request_that_the_host_cannot_fulfil_leaves_nothing`, `requests_for_other_blocks_change_nothing` |
| FC 6076 | Sizes in MiB wrapped | `no_text_makes_parsing_panic`, `other_mistakes_are_told_apart` |
| FC 6449, CH 8780 | Hotplug range or pmem device overlapped boot memory, or was at a fixed address | `the_hotplug_range_follows_boot_memory`, `an_attached_file_follows_all_other_ranges` |
| CH 9248, CH 8428, CH 9201 | Invalid resize was accepted, or a resize deadlocked | `the_size_cannot_fall_below_the_size_at_boot`, `several_sizes_change_atomically` |
| CH 7828 | Undefined behaviour in the parser of memory ranges | `arbitrary_bytes_do_not_cause_a_panic`. The snapshot parsers contain no `unsafe` code. |
| CH 8246, CH 8126 | Private memory used a memfd, which increased memory use | `private_memory_is_zeroed_and_aligned` |

## PCI hotplug

| Upstream | Fixed bug | Kiln |
|---|---|---|
| CH 9293 | Device that the guest had ejected without a request stayed in the configuration | `a_guest_can_eject_a_device_itself` |
| CH 8739 | Removal could not be repeated if the guest had missed the request | `a_guest_uses_a_disk_while_it_has_it`, `the_guest_reads_each_event_once` |
| CH 8559 | Second removal request for a network card caused a panic | `a_guest_uses_a_disk_while_it_has_it`. The spec contains a device until the guest has released it. |
| CH 9415 | Snapshot lost the pending events of the slots | `a_snapshot_contains_devices_and_their_events`, `pending_events_survive_a_restore` |
| CH 8369 | Guest found a device before its setup was complete | `a_guest_uses_a_disk_while_it_has_it`. Kiln connects a device while all vCPUs are paused. |

## vCPUs and clocks

| Upstream | Fixed bug | Kiln |
|---|---|---|
| FC 6254 | A vCPU was paused in the middle of an I/O instruction | `the_state_of_a_paused_vcpu_includes_its_last_access` |
| FC 6200, FC 6598, CH 9300, CH 9273, CH 9351 | Restored vCPUs had different time stamp counters, or late timers | `all_clocks_of_a_guest_stay_synchronized`, `a_restored_guest_has_the_right_time` |
| FC 6562, FC 5809 | Guest clock jumped after a restore | `no_time_passes_for_a_guest_whose_clock_continues`, `a_restored_guest_with_the_clock_of_kvm_has_the_right_time` |
| FC 5494, FC 5007 | Watchdog of a paused guest reported a lockup | `a_vm_can_be_paused_and_resumed`. Kiln calls `KVM_KVMCLOCK_CTRL` before it resumes a vCPU. |
| FC 6477 | Snapshot failed with 256 or more model-specific registers, or left some out | `only_refused_registers_are_left_out` |
| FC 6302, CH 7508 | AMX state was lost after a restore, or a guest saw AMX features without support | `amx_needs_the_state_of_its_registers`. Guests cannot use AMX. |
| CH 9149 | Size of the extended state was not validated | `invalid_states_are_rejected` |
| FC 6501, CH 8924 | Shadow stack state was not saved | `shadow_stacks_are_never_seen` |
| FC 5738 | Snapshot left out registers of KVM | `only_refused_registers_are_left_out`. Kiln saves every register that KVM lists. |
| FC 6120 | Registers were read before CPUID was set | Kiln reads no register values to construct a CPU profile. |
| CH 8996, CH 9116 | Nested state was restored in the wrong order, or on a host without it | `the_length_must_match_the_size_field`, `a_vcpu_continues_in_another_vm` |
| CH 8659, CH 8726, CH 8854 | Restore did not compare all processor features | `all_that_is_missing_is_named`, `a_guest_always_fits_the_host_that_it_started_on` |
| CH 7087, CH 8731, CH 7893, CH 7485, CH 7495, CH 9321 | CPUID topology was wrong | `an_intel_guest_sees_its_own_topology`, `an_amd_guest_sees_its_own_topology` |
| FC 4995, CH 8291 | AMD guest saw too few CPUID leaves, or a wrong address size | `an_amd_guest_sees_its_own_topology`, `a_profile_can_change_the_model_and_the_addresses` |
| CH 9317, CH 9330, CH 9336, CH 7086 | Zero vCPUs, zero queues or invalid address sizes were accepted | `invalid_combinations_are_refused`, `an_invalid_profile_has_a_precise_error` |
| CH 7349 | More than 255 vCPUs broke hotplug | `every_vcpu_has_an_entry_that_its_id_fits_in`. Kiln has a limit of 255 vCPUs. |
| CH 8611 | Guest could remove a vCPU without a request, also the first one | `only_requested_vcpus_can_be_released` |
| CH 7990, CH 8092 | Pause during an access to the CPU hotplug registers caused a deadlock | `pauses_do_not_disturb_changes_of_the_vcpus` |
| CH 9339 | Snapshot left out the active vCPUs and the hotplug registers | `a_restored_guest_keeps_its_vcpus_and_requests` |
| FC 5046 | `EINTR` made `KVM_CREATE_VM` fail | `vm_creation_is_repeated_after_a_signal` |

## Snapshots and lazy restore

| Upstream | Fixed bug | Kiln |
|---|---|---|
| FC 6321 | Failed snapshot lost the list of changed pages | `a_chain_has_the_contents_of_a_full_snapshot`, `a_failed_snapshot_does_not_change_the_vm` |
| FC 5705 | Incremental snapshot was wrong with several memory slots | `an_incremental_snapshot_contains_changes_of_hotplug_memory`, `ranges_across_a_gap_in_the_memory_are_split` |
| FC 6253, FC 6274 | Devices marked too many pages as changed | `only_written_pages_are_marked` |
| CH 9015 | Data that a device wrote during a copy of the memory was lost | `a_range_in_flight_at_the_start_of_tracking_is_marked`, `a_range_is_marked_as_written_on_drop` |
| FC 6563 | Devices ran in a VM that was restored as paused | `a_restored_device_continues_at_the_saved_position` |
| FC 6283 | A block device could not contain the memory | Kiln snapshots are directories of regular files. A pipe or a socket carries a stream: `a_guest_and_its_disk_are_restored_from_a_pipe`. |
| FC 5122 | Memory server received an empty message | `a_failed_or_unresponsive_server_stops_the_vm`, `the_page_shows_every_message_as_it_is` |
| CH 8897, CH 6884 | Short reads and writes truncated files | `what_is_written_is_read`, `a_short_file_leaves_zeros`, `a_truncated_file_is_rejected` |
| CH 8694, CH 8849 | Lazy restore failed with huge pages or file-backed memory | `each_page_is_mapped_from_the_newest_file`, `an_unreadable_piece_blocks_its_readers` |
| CH 8928 | Guest continued with pages that a failed restore had not loaded | `a_truncated_snapshot_stops_the_vm`, `a_paused_vm_with_lost_memory_cannot_resume` |
| CH 7674 | Restore needed write access to the snapshot | `guests_share_the_file_and_have_private_changes` |
| CH 9363 | Snapshot left out the state of platform devices | `a_restored_port_behaves_like_the_original`, `it_goes_on_from_its_state`, `the_snapshots_of_all_releases_are_read` |

## Platform devices and the serial console

| Upstream | Fixed bug | Kiln |
|---|---|---|
| FC 6218, CH 9187, CH 9263, CH 9347 | Serial input or output stopped after an interrupt was masked or lost | `input_that_arrives_while_interrupts_are_disabled_raises_one_when_they_are_enabled`, `receive_interrupts_have_priority` |
| FC 5764 | Serial output stopped after a restore | `a_restored_port_behaves_like_the_original` |
| FC 5698 | FIFO without a reader was an error | `a_fifo_without_a_reader_does_not_delay_the_end_of_the_console` |
| CH 7502, CH 8823, CH 7911 | Console failed after a reboot or a client's disconnect | `clients_share_the_console_and_can_detach`, `a_vm_continues_after_a_reboot_of_its_guest` |
| FC 5760 | Linux before 6.10 did not recognise the VMGenID device | `a_guest_finds_the_identity_of_its_machine` |
| FC 5074 | Shutdown request had no effect with ACPI | `a_guest_shuts_down_when_its_power_button_is_pressed` |
| CH 8426 | Incomplete `_S5_` package crashed OpenBSD | `a_device_is_as_the_compiler_of_acpica_has_it`. The package has the values of both registers. |
| CH 8405 | Access to an ACPI device caused a panic | `only_the_soft_off_state_powers_off`, fuzz target `registers` |
| FC 6211 | Debt of less than one millisecond stopped the rate limiter | `a_debt_of_less_than_a_millisecond_ends` |

## vhost-user devices

| Upstream | Fixed bug | Kiln |
|---|---|---|
| CH 8613, CH 8592, CH 8759, CH 8463 | Reconnection repeated only a part of the handshake, lost the requests in flight, or could not be aborted | `a_new_back_end_repeats_only_the_requests_in_flight`, `a_network_continues_without_a_record`, `a_reset_does_not_wait_for_a_back_end`, `a_guest_does_not_notice_restarts_of_a_back_end` |
| CH 8841 | Back end crashed the VMM by shrinking the guest memory | `reserved_pages_can_be_shared`. All shared memory is sealed. |
| CH 8824 | New size of a disk did not reach the guest | `a_new_size_reaches_the_guest` |
| CH 7617 | Back ends refused the request for the configuration space | `registers_state_the_queues_of_the_guest`. Kiln requests only registers that all versions of a back end know. |
| CH 9362 | Devices stayed stopped after a failed snapshot | `a_cancelled_pause_keeps_the_requests_in_flight` |
| CH 9131, CH 8361 | Migration missed the writes of a back end | The guest is paused for the whole copy, and `a_saved_guest_continues_with_another_back_end` covers it. |
| CH 8920 | Restored devices could not be migrated again | `a_saved_guest_continues_with_another_back_end` |
| CH 8135 | Rate limits were accepted without an effect | The type of these devices in the spec has no rate limits. |
| CH 8564 | Generic device had two names for its type | The spec has one name. |
| CH 9205, CH 8182, FC 6204 | Hotplug of memory or of a device failed or hung | The spec excludes `memory.max`, and these devices cannot be hotplugged. |
| FC 6083 | Read-only back end was not recognised | `only_supported_features_are_offered`. The guest learns of the feature from the back end. |

## API, process and confinement

| Upstream | Fixed bug | Kiln |
|---|---|---|
| CH 9326 (GHSA-3r3x-6hgg-2m38) | Memory of a device was freed at shutdown while the guest could access it | `memory_remains_mapped_until_the_last_vcpu_is_dropped`, `an_attached_file_remains_mapped_until_the_last_vcpu_is_dropped`, `a_detached_file_stays_mapped_while_it_is_in_a_buffer_list`, `a_pmem_device_can_leave_during_transfers_of_a_disk` |
| CH 8018, CH 8325 | API socket stayed after a failed start | `the_path_goes_away_with_its_owner`, `only_an_abandoned_socket_is_replaced` |
| CH 8665, CH 8946, CH 8640, CH 8851, CH 8320 | HTTP status codes were wrong | `every_code_has_a_suitable_status`, `invalid_requests_have_a_code_and_a_pointer` |
| FC 4921, FC 5418, FC 5884, CH 9370, CH 9160, CH 8674, CH 8675, CH 8244, CH 8278, CH 8543, CH 8544, CH 8571, CH 8321, CH 7716, CH 7726, CH 7445, CH 7017 | OpenAPI document differed from the API | `the_checked_in_document_is_up_to_date`. The document is generated from the code. |
| FC 4991 | Partial update required unrelated fields | `flags_are_combined_into_one_document`, `a_running_vm_can_be_resized` |
| CH 8752 | Request body limit was too small | The limit is 1 MiB, and `oversized_requests_are_refused_early` covers it. Metadata has a limit of 64 KiB. |
| FC 6406 | Log contained the metadata of a VM | The API server logs no request bodies. |
| CH 9214, CH 9215, CH 9176, CH 9138, CH 9140, CH 8511, CH 8331 | Invalid configuration caused a panic | `no_input_causes_a_panic`, `arbitrary_bytes_do_not_panic`, `the_help_of_every_command_has_valid_examples` |
| CH 7778 | Repeated command line options replaced each other | `flags_override_the_fields_of_a_file_and_extend_its_lists` |
| CH 9062 | Main thread had no seccomp filter | `anything_else_ends_the_process` |
| CH 9119, CH 9405, CH 7334, CH 7335 | Landlock rules were too broad, too narrow for a device, or missing without an error | `nothing_is_allowed_without_a_rule`, `only_what_a_rule_names_can_be_removed`, `a_host_without_landlock_can_run_vms` |
| CH 8681, CH 8682, CH 8779, CH 8808, CH 8814, CH 8832, CH 8954, CH 8957, CH 7596, CH 7477, CH 7497, CH 7518, CH 7454, CH 7327, CH 6967, FC 5052 | Seccomp filter lacked a system call | `a_thread_can_do_its_work`. All lab tests run with the filters of a release. |
| FC 6490 | Jailer did not find misc devices with a minor number below 100 | The jailer copies the device number of the host's `/dev/userfaultfd` and does not read `/proc/misc`. |
| FC 5959, FC 5034, FC 5045 | Jailer refused symbolic links, computed a wrong CPU time, or received `SIGHUP` | `only_paths_below_the_hierarchy_are_groups`. The jailer computes no CPU time and creates no PID namespace. |
| FC 6086, FC 6143 | Signal handler deadlocked in the logger | `a_signal_at_any_moment_ends_the_process`, `a_copy_can_write_to_the_log_whatever_other_threads_do` |
| CH 9257, CH 8327 | Log used the wrong time zone | `event_times_are_rfc_3339`. Times are in UTC. |
| CH 8878 | Metrics reported a latency before the first request | `metrics_of_missing_devices_are_omitted` |
| CH 7969, CH 7371, CH 7679, CH 8271 | Memory size was wrong, and file descriptors of removed devices leaked | `the_memory_of_a_guest_grows_and_shrinks`, `a_descriptor_that_was_not_passed_is_refused` |

## Live migration

| Upstream | Fixed bug | Kiln |
|---|---|---|
| CH 9221 | Source processed the queues of a guest that was already running on the destination | The source and the destination never share memory. `a_running_guest_moves_with_its_memory_and_disk` |
| CH 8660 | Source and destination waited forever for a lost host | `a_silent_host_is_given_up` |
| CH 8656, CH 8795 | Threads and sockets remained after a failure | A migration starts no threads. The same process receives a VM after a failure in `a_vm_arrives_as_a_background_vm`. |
| CH 8890 | Source resumed a guest that may have been running on the destination | `a_connection_lost_after_the_release_leaves_the_outcome_unknown` |
| CH 9066 | Documentation did not warn about connections without encryption | Kiln accepts VMs from other hosts only through `kiln expose`, which requires mutual TLS. `a_vm_moves_through_a_gateway` |
| CH 9020 | Postcopy corrupted guests with vhost-user or passed-through devices | Kiln has no postcopy, and refuses to migrate VMs with vhost-user devices. |

## aarch64

| Upstream | Fixed bug | Kiln |
|---|---|---|
| FC 6580 | RAM overlapped the addresses of pmem and memory hotplug in large guests | `the_hotplug_range_follows_boot_memory`, `an_attached_file_follows_all_other_ranges` |
| FC 6301 | Interrupt controller state of all vCPUs except the first was lost (GICv2) | Kiln requires a GICv3. |
| CH 8638, CH 9270 | Interrupt controller state of all vCPUs except the first was lost, or was truncated (GICv3) | `a_guest_boots_and_works_during_continuous_moves`, with three vCPUs |
| CH 9312 | Restored guest had disabled or inactive interrupts enabled or active | A restore clears both states before it sets them. `a_reset_restores_the_initial_state` |
| CH 9171, CH 8268 | Saving a vCPU with SVE failed, and so did creating a vCPU without SVE | `a_vector_is_part_of_the_state`, `a_vcpu_has_the_vectors_of_the_host_unless_they_are_hidden` |
| FC 5780 | Cache types in `CLIDR_EL1` differed from the device tree | `a_guest_knows_the_caches_of_the_host` |
| CH 8617 | Device tree had several nodes with the same name | `a_vcpu_refers_to_its_own_and_to_the_shared_cache` |
| FC 5538 | Device tree did not declare coherent DMA | The PCI node has the property `dma-coherent`. |
| CH 9314 | Device tree lacked the virtual IOMMU of further PCI segments | Kiln has one PCI segment and no virtual IOMMU. |
| CH 8861 | ACPI tables lacked the interrupt of the performance monitors | Kiln has no performance monitors for aarch64 guests yet. |
| CH 8710 | Clean shutdown was treated as a reboot | `the_reason_of_a_stop_is_reported` |
| CH 7199 | Real-time clock raised an interrupt that the guest could not clear | The clock has no interrupt. |
| CH 7331 | Landlock rules did not allow reading the description of the caches | Kiln reads the description before it creates the vCPU threads. |
| FC 5956 | Jailer changed the owner of a file by its path after the creation | The jail contains no copies of cache descriptions. |
| FC 4207 | Only 64 of 96 devices worked | Devices use message-signalled interrupts, and PCI limits their number to 31. |
| FC 5222, FC 4916 | Queues failed on hosts with pages of 16 KiB | Kiln refuses such hosts. `only_pages_of_4_kib_are_supported` |
| FC 6540 | Tests depended on the speed of the guest | Not a bug of the product. |

## Bugs in features that Kiln does not have

These bugs apply when Kiln adds the feature.

| Feature | Upstream |
|---|---|
| Riscv64 | CH 8941 |
| CPU affinity settings | CH 8972, CH 8843 |
| VFIO, vfio-user and vDPA | CH 9416, CH 9365, CH 9105, CH 9110, CH 7018, CH 9297, CH 8840, CH 8734, CH 8367, CH 7964, CH 7676, CH 7364, CH 7064 |
| Windows guests, planned | CH 9075, CH 8380, CH 7492 |
| Virtual IOMMU | CH 9397, CH 9098, CH 9114, CH 9246, CH 8650, CH 8520, CH 8023 |
| pvmemcontrol, pvpanic, ivshmem, virtio-rtc, TPM and `fw_cfg` | CH 9400, CH 9117, CH 9123, CH 9190, CH 9305, CH 9337, CH 8816, CH 8994, CH 8507, CH 8305, CH 8312 |
| Confidential VMs and IGVM | CH 9142, CH 9158, CH 8992, CH 8884, CH 8129 |
| Microsoft Hypervisor hosts | CH 9084, CH 9193, CH 9207, CH 9346, CH 9433, CH 9445, CH 8809, CH 7543, CH 6968 |
| virtio-console | CH 7802 |
| ACPI NUMA tables | CH 8766 |
| Seccomp filters written by users | FC 6516 |

The following fixes change performance, tests, metrics, dependencies or documentation only: FC 5143,
CH 9368, CH 9372, CH 9373, CH 9385, CH 9357, CH 9383, CH 8384, CH 7864, CH 7702, CH 7602, CH 7606
and CH 7515. CH 8883 updates a dependency with a known vulnerability. For Kiln, `cargo deny` reports
such dependencies.
