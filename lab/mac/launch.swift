// Runs a Linux VM with KVM on a Mac, through Virtualization.framework.
//
//   launch IMAGES DISK SHARE TIME_LIMIT_SECONDS
//
// The directory IMAGES contains `kernel` and `initramfs`. The VM writes to the file DISK and to the
// directory SHARE. It has no network. Its console is the standard output. The VM exists only in this
// process, so none remains when the process ends.

import Foundation
import Virtualization

/// Prints a message, and ends the process and the VM.
func fail(_ message: String) -> Never {
  FileHandle.standardError.write(Data("error: \(message)\n".utf8))
  exit(1)
}

/// Ends the process when the VM stops.
final class StopObserver: NSObject, VZVirtualMachineDelegate {
  func guestDidStop(_ machine: VZVirtualMachine) {
    exit(0)
  }

  func virtualMachine(_ machine: VZVirtualMachine, didStopWithError error: Error) {
    fail("the VM has failed: \(error.localizedDescription)")
  }
}

/// Returns the configuration of the VM.
func configuration(images: URL, disk: URL, share: URL) throws -> VZVirtualMachineConfiguration {
  let loader = VZLinuxBootLoader(kernelURL: images.appending(path: "kernel"))
  loader.initialRamdiskURL = images.appending(path: "initramfs")
  loader.commandLine = "console=hvc0 quiet root=/dev/vda rw init=/sbin/run-job-as-init"

  let platform = VZGenericPlatformConfiguration()
  platform.isNestedVirtualizationEnabled = true

  let console = VZVirtioConsoleDeviceSerialPortConfiguration()
  console.attachment = VZFileHandleSerialPortAttachment(
    fileHandleForReading: nil, fileHandleForWriting: .standardOutput)

  // The disk is a temporary copy, so its data does not have to survive a crash of the Mac.
  let storage = try VZDiskImageStorageDeviceAttachment(
    url: disk, readOnly: false, cachingMode: .cached, synchronizationMode: .none)

  let sharedDirectory = VZVirtioFileSystemDeviceConfiguration(tag: "share")
  sharedDirectory.share = VZSingleDirectoryShare(
    directory: VZSharedDirectory(url: share, readOnly: false))

  let machine = VZVirtualMachineConfiguration()
  machine.bootLoader = loader
  machine.platform = platform
  machine.cpuCount = 8
  machine.memorySize = 4 << 30
  machine.serialPorts = [console]
  machine.storageDevices = [VZVirtioBlockDeviceConfiguration(attachment: storage)]
  machine.directorySharingDevices = [sharedDirectory]
  machine.entropyDevices = [VZVirtioEntropyDeviceConfiguration()]
  try machine.validate()
  return machine
}

let arguments = CommandLine.arguments
guard arguments.count == 5, let timeLimit = Double(arguments[4]) else {
  fail("usage: launch IMAGES DISK SHARE TIME_LIMIT_SECONDS")
}
guard VZGenericPlatformConfiguration.isNestedVirtualizationSupported else {
  fail("KVM in a VM requires an Apple M3 or later, and macOS 15 or later")
}

let machine: VZVirtualMachine
do {
  machine = VZVirtualMachine(
    configuration: try configuration(
      images: URL(filePath: arguments[1]), disk: URL(filePath: arguments[2]),
      share: URL(filePath: arguments[3])))
} catch {
  fail("the configuration of the VM is invalid: \(error.localizedDescription)")
}
let observer = StopObserver()
machine.delegate = observer
machine.start { result in
  if case .failure(let error) = result {
    fail("the VM did not start: \(error.localizedDescription)")
  }
}
DispatchQueue.main.asyncAfter(deadline: .now() + timeLimit) {
  fail("the VM did not stop within \(Int(timeLimit)) s")
}
dispatchMain()
