using System;
using System.Collections.Generic;
using System.IO;
using Xunit;

namespace Bimmux.RevitDaemon.Tests
{
    public class ProtocolVersionTests
    {
        [Fact]
        public void InstanceRegistry_ProtocolVersion_IsOne()
        {
            Assert.Equal(1, InstanceRegistry.ProtocolVersion);
        }

        [Fact]
        public void InstanceRegistry_BuildSnapshot_IncludesProtocolVersion_InRegistryAndPingPayloads()
        {
            var tempRoot = Path.Combine(Path.GetTempPath(), $"bimmux_proto_test_{Guid.NewGuid():N}");
            try
            {
                var registry = new InstanceRegistry(tempRoot);

                var registrySnap = registry.BuildSnapshot(includeUptime: false);
                Assert.True(registrySnap.ContainsKey("protocol_version"));
                Assert.Equal(InstanceRegistry.ProtocolVersion, Assert.IsType<int>(registrySnap["protocol_version"]));
                Assert.False(registrySnap.ContainsKey("uptime_ms"));

                var pingSnap = PipeServer.BuildPingResult(registry);
                Assert.True(pingSnap.ContainsKey("protocol_version"));
                Assert.Equal(InstanceRegistry.ProtocolVersion, Assert.IsType<int>(pingSnap["protocol_version"]));
                Assert.True(pingSnap.ContainsKey("uptime_ms"));

                // Verify JSON serialization round-trip preserves protocol_version as an integer.
                var serialized = JsonCodec.Serialize(pingSnap);
                var decoded = JsonCodec.DeserializeObject(serialized);
                Assert.Equal((long)InstanceRegistry.ProtocolVersion, Assert.IsType<long>(decoded["protocol_version"]));

                // Verify Flush writes protocol_version into the instance discovery file.
                registry.Flush();
                var instanceFile = Path.Combine(tempRoot, "instances", registry.Pid + ".json");
                Assert.True(File.Exists(instanceFile));
                var flushed = JsonCodec.DeserializeObject(File.ReadAllText(instanceFile));
                Assert.Equal((long)InstanceRegistry.ProtocolVersion, Assert.IsType<long>(flushed["protocol_version"]));
            }
            finally
            {
                if (Directory.Exists(tempRoot))
                    Directory.Delete(tempRoot, recursive: true);
            }
        }
    }
}
