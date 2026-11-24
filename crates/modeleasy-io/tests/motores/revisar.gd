# Abre cada .glb del proyecto como lo dejó el importador de Godot (escena
# empaquetada) y escribe en una línea «MODELEASY_JSON {...}» lo que hay:
# mallas, caja de las que no tienen skin, esqueletos, animaciones (duración
# y bucle), cuerpos y formas de colisión, cámaras, luces y materiales.
extends SceneTree

func _initialize() -> void:
	var out := {}
	for f in DirAccess.get_files_at("res://"):
		if f.ends_with(".glb"):
			out[f] = describe(f)
	print("MODELEASY_JSON " + JSON.stringify(out))
	quit()

func describe(f: String) -> Dictionary:
	var packed = load("res://" + f)
	if not packed is PackedScene:
		return {"error": "no se carga como escena"}
	# Sin añadirla al árbol (en _initialize aún no tiene ventana): las
	# transformaciones globales se acumulan al recorrerla.
	var root: Node = packed.instantiate()
	var d := {"meshes": 0, "skinned": 0, "bones": [], "animations": {}, "bodies": 0,
		"shapes": [], "cameras": 0, "lights": 0, "box": null, "materials": {}}
	walk(root, d, Transform3D.IDENTITY)
	if d.box != null:
		d.box = _box(d.box)
	root.free()
	return d

func walk(n: Node, d: Dictionary, parent: Transform3D) -> void:
	var xf: Transform3D = parent * n.transform if n is Node3D else parent
	if n is MeshInstance3D and n.mesh != null:
		d.meshes += 1
		if n.skin == null:
			var box: AABB = xf * n.get_aabb()
			d.box = box if d.box == null else d.box.merge(box)
		else:
			d.skinned += 1
		for i in n.mesh.get_surface_count():
			var m = n.get_active_material(i)
			if m is BaseMaterial3D:
				d.materials[m.resource_name] = {"transparency": m.transparency,
					"refraction": m.refraction_enabled, "albedo": m.albedo_color.to_html()}
	elif n is Skeleton3D:
		d.bones.append(n.get_bone_count())
	elif n is AnimationPlayer:
		for name in n.get_animation_list():
			var a: Animation = n.get_animation(name)
			d.animations[name] = {"length": a.length, "loop": a.loop_mode != Animation.LOOP_NONE,
				"tracks": a.get_track_count()}
	elif n is StaticBody3D:
		d.bodies += 1
	elif n is CollisionShape3D:
		d.shapes.append(n.shape.get_class() if n.shape else "ninguna")
	elif n is Camera3D:
		d.cameras += 1
	elif n is Light3D:
		d.lights += 1
	for c in n.get_children():
		walk(c, d, xf)

func _box(b: AABB) -> Array:
	return [b.position.x, b.position.y, b.position.z, b.end.x, b.end.y, b.end.z]
