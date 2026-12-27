import Foundation

if CommandLine.arguments.count > 1 {
    let path = CommandLine.arguments[1]
    var resulting: NSURL?
    do {
        try FileManager.default.trashItem(at: URL(fileURLWithPath: path), resultingItemURL: &resulting)
        print("single=ok resulting=\(resulting?.path ?? "nil")")
    } catch let error as NSError {
        print("single=error domain=\(error.domain) code=\(error.code) description=\(error.localizedDescription)")
    }
    exit(0)
}

func trash(_ path: String) -> String {
    let url = URL(fileURLWithPath: path)
    var resulting: NSURL?
    do {
        try FileManager.default.trashItem(at: url, resultingItemURL: &resulting)
        return "ok resulting=\(resulting?.path ?? "nil")"
    } catch let error as NSError {
        return "error domain=\(error.domain) code=\(error.code) description=\(error.localizedDescription)"
    }
}

func type(_ path: String) -> String {
    (try? FileManager.default.attributesOfItem(atPath: path)[.type]) as? String ?? "missing"
}

func removeIfPresent(_ path: String) {
    if FileManager.default.fileExists(atPath: path) {
        try? FileManager.default.removeItem(atPath: path)
    }
}

let base = NSTemporaryDirectory() + "ghost-c04-swift-" + UUID().uuidString
try! FileManager.default.createDirectory(atPath: base, withIntermediateDirectories: true)
print("base=\(base)")
var failed = false

// Success and collision: two different directories with the same basename.
var resultingPaths: [String] = []
for index in 1...2 {
    let parent = base + "/case\(index)"
    let target = parent + "/node_modules"
    try! FileManager.default.createDirectory(atPath: target, withIntermediateDirectories: true)
    try! ("x" as String).write(toFile: target + "/index.js", atomically: true, encoding: .utf8)
    let result = trash(target)
    print("collision\(index)=\(result)")
    if let range = result.range(of: "resulting=") {
        resultingPaths.append(String(result[range.upperBound...]))
    }
}
let collisionUnique = Set(resultingPaths).count == resultingPaths.count && resultingPaths.count == 2
print("collision_unique=\(collisionUnique)")
if !collisionUnique { failed = true }
for path in resultingPaths where !path.isEmpty { removeIfPresent(path) }

// Permission: parent is not writable.
let deniedParent = base + "/denied"
let deniedTarget = deniedParent + "/node_modules"
try! FileManager.default.createDirectory(atPath: deniedTarget, withIntermediateDirectories: true)
try! FileManager.default.setAttributes([.posixPermissions: 0o500], ofItemAtPath: deniedParent)
let permissionResult = trash(deniedTarget)
print("permission=\(permissionResult)")
if !(permissionResult.contains("code=513") && FileManager.default.fileExists(atPath: deniedTarget)) { failed = true }
try! FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: deniedParent)
removeIfPresent(deniedParent)

// Symlink at target path: determine whether the API moves the link or its target.
let linkParent = base + "/linkcase"
let linkTarget = linkParent + "/node_modules"
let realTarget = base + "/real-target"
try! FileManager.default.createDirectory(atPath: linkParent, withIntermediateDirectories: true)
try! FileManager.default.createDirectory(atPath: realTarget, withIntermediateDirectories: true)
try! FileManager.default.createSymbolicLink(atPath: linkTarget, withDestinationPath: realTarget)
let linkResult = trash(linkTarget)
print("symlink=\(linkResult)")
let symlinkTargetStillExists = FileManager.default.fileExists(atPath: realTarget)
print("symlink_target_still_exists=\(symlinkTargetStillExists)")
if !symlinkTargetStillExists { failed = true }
if let range = linkResult.range(of: "resulting=") {
    let resultPath = String(linkResult[range.upperBound...])
    let resultType = type(resultPath)
    print("symlink_result_type=\(resultType)")
    if resultType != "NSFileTypeSymbolicLink" { failed = true }
    removeIfPresent(resultPath)
}
removeIfPresent(linkParent)
removeIfPresent(realTarget)
removeIfPresent(base)
if failed { exit(1) }
