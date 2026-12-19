# bimmux Live Bridge Extension Loader for SketchUp 2021-2026
# Auto-starts a local loopback TCP JSON-RPC bridge for `bimmux-sketchup live ...`.

require 'sketchup.rb'
require 'extensions.rb'

module BimmuxBridge
  unless file_loaded?(__FILE__)
    ext = SketchupExtension.new('bimmux Live Bridge', 'bimmux_bridge/main')
    ext.description = 'Local JSON-RPC bridge for bimmux UNIX 3D <-> Revit CLI pipeline.'
    ext.version     = '0.1.0'
    ext.copyright   = '2026 {arch++} (MIT)'
    ext.creator     = '{arch++}'
    Sketchup.register_extension(ext, true)
    file_loaded(__FILE__)
  end
end
