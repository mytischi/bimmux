# bimpipe Live Bridge Extension Loader for SketchUp 2021-2026
# Auto-starts a local loopback TCP JSON-RPC bridge for `bimpipe-sketchup live ...`.

require 'sketchup.rb'
require 'extensions.rb'

module BimpipeBridge
  unless file_loaded?(__FILE__)
    ext = SketchupExtension.new('bimpipe Live Bridge', 'bimpipe_bridge/main')
    ext.description = 'Local JSON-RPC bridge for bimpipe UNIX 3D <-> Revit CLI pipeline.'
    ext.version     = '0.1.0'
    ext.copyright   = '2026 {arch++} (MIT)'
    ext.creator     = '{arch++}'
    Sketchup.register_extension(ext, true)
    file_loaded(__FILE__)
  end
end
