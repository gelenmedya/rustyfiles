// From macos: swiftc Sources/RustyFiles/CachedFolderSize.swift Tests/CachedFolderSizeTests.swift -o size-test && ./size-test
import Foundation

@main
struct CachedFolderSizeTests {
    static func main() throws {
        let legacy = Data("""
            {"good":[42,1.5],"empty":[0,2],"negative":[-1,2],"large":[1e30,3],
             "limit":[18446744073709551616,4],"short":[5],"long":[6,7,8],
             "null":null,"badSize":[null,5],"nan":["NaN",6],"badTime":[7,"NaN"]}
            """.utf8)
        let sizes = CachedFolderSize.decode(legacy)
        precondition(sizes.count == 2)
        precondition(sizes["good"]?.bytes == 42 && sizes["good"]?.timestamp == 1.5)
        precondition(sizes["empty"]?.bytes == 0)
        precondition(CachedFolderSize.decode(Data(#"{"bad":[NaN,0]}"#.utf8)).isEmpty)
        precondition(CachedFolderSize.decode(Data("{".utf8)).isEmpty)

        let mixed = Data(#"{"good":{"bytes":5,"timestamp":2},"bad":{"bytes":-1,"timestamp":0}}"#.utf8)
        let recovered = CachedFolderSize.decode(mixed)
        precondition(recovered.count == 1 && recovered["good"]?.bytes == 5)

        let encoded = try JSONEncoder().encode(["big": CachedFolderSize(bytes: UInt64.max, timestamp: 12.5)])
        let saved = CachedFolderSize.decode(encoded)
        precondition(saved["big"]?.bytes == UInt64.max && saved["big"]?.timestamp == 12.5)
    }
}
