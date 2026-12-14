## Adds the spring bones listed by rig_model.py to an imported model.
##   var model := load("res://x.glb").instantiate()
##   preload("res://springs.gd").apply(model, "res://x.glb.springs.json")
const AXES := {
	"+X": SkeletonModifier3D.BONE_DIRECTION_PLUS_X, "-X": SkeletonModifier3D.BONE_DIRECTION_MINUS_X,
	"+Y": SkeletonModifier3D.BONE_DIRECTION_PLUS_Y, "-Y": SkeletonModifier3D.BONE_DIRECTION_MINUS_Y,
	"+Z": SkeletonModifier3D.BONE_DIRECTION_PLUS_Z, "-Z": SkeletonModifier3D.BONE_DIRECTION_MINUS_Z,
}

static func apply(model: Node, json_path: String) -> SpringBoneSimulator3D:
	var springs: Array = JSON.parse_string(FileAccess.get_file_as_string(json_path))
	var found := model.find_children("*", "Skeleton3D", true, false)
	if found.is_empty() or springs.is_empty():
		return null
	var skeleton := found[0] as Skeleton3D
	var sim := SpringBoneSimulator3D.new()
	skeleton.add_child(sim)
	sim.setting_count = springs.size()
	for i in springs.size():
		var s: Dictionary = springs[i]
		var root := skeleton.find_bone(s.root)
		var end := skeleton.find_bone(s.end)
		sim.set_root_bone(i, root)
		sim.set_end_bone(i, end)
		sim.set_extend_end_bone(i, true)
		# Sculta joints have no rest rotation, so "from parent" would aim along the parent link;
		# end_axis says which joint axis the end bone actually runs along.
		sim.set_end_bone_direction(i, AXES.get(s.get("end_axis", ""), SkeletonModifier3D.BONE_DIRECTION_FROM_PARENT))
		sim.set_end_bone_length(i, float(s.get("end_length", 0.05)))
		sim.set_stiffness(i, float(s.get("stiffness", 1.2)))
		sim.set_drag(i, float(s.get("drag", 0.35)))
		sim.set_gravity(i, float(s.get("gravity", 0.0)))
	return sim
