"""A stand-in for the part of Blender's `bpy` that a sprite kit uses, drawing with `sculta sprite`.

A recipe written for headless Blender runs unchanged:

    pip install mathutils numpy pillow
    PYTHONPATH=tools/sprite-bpy SCULTA=target/release/sculta python3 recipe.py

It keeps the scene in Python. `bpy.ops.render.render` turns it into one `sculta sprite` job:
the picture, the team mask (materials named mask_on / mask_off) or the shadow (a shadow
catcher plane in the scene). Anything it does not know raises, so nothing is silently dropped.

SCULTA_SPP   multiplies the recipe's Cycles samples (default 1); 0.5 halves every
             pass for a quicker render with a little more noise
SCULTA_JOBS  keeps the job files in this folder, for looking at
"""
import json
import math
import os
import shutil
import struct
import subprocess
import sys
import tempfile
import zlib
from types import SimpleNamespace

from mathutils import Euler, Matrix, Quaternion, Vector


class BVHTree:
    """`mathutils.bvhtree.BVHTree`, as far as recipes use it: which polygons of two
    shapes cut through each other. The pip `mathutils` package leaves it out."""

    def __init__(self, verts, polygons):
        self.triangles = []
        for i, f in enumerate(polygons):
            for a, b in zip(f[1:], f[2:]):
                t = (Vector(verts[f[0]]), Vector(verts[a]), Vector(verts[b]))
                lo, hi = [min(p[k] for p in t) for k in range(3)], [max(p[k] for p in t) for k in range(3)]
                self.triangles.append((lo[0], hi[0], lo, hi, t, i))
        self.triangles.sort(key=lambda t: t[0])

    @classmethod
    def FromPolygons(cls, vertices, polygons, **_):
        return cls(vertices, polygons)

    def overlap(self, other):
        from mathutils.geometry import intersect_ray_tri

        def pierces(a, b):
            return any((hit := intersect_ray_tri(*b, a[(k + 1) % 3] - a[k], a[k], True)) is not None
                       and (hit - a[k]).length <= (a[(k + 1) % 3] - a[k]).length for k in range(3))
        pairs = set()
        for x0, x1, lo, hi, t, i in self.triangles:
            for y0, _, lo2, hi2, u, j in other.triangles:
                if y0 > x1:
                    break
                if all(lo[k] <= hi2[k] and lo2[k] <= hi[k] for k in range(3)) and (pierces(t, u) or pierces(u, t)):
                    pairs.add((i, j))
        return list(pairs)


sys.modules.setdefault('mathutils.bvhtree', SimpleNamespace(BVHTree=BVHTree))


class Bag:
    """Settings that are only stored; the renderer reads what it needs."""

    def __init__(self, **values):
        self.__dict__.update(values)


class Named(list):
    """A Blender ID collection: by index or name, unique names."""

    def __init__(self, make):
        super().__init__()
        self.make = make

    def unique(self, name):
        taken, n, out = {x.name for x in self}, 0, name
        while out in taken:
            n += 1
            out = '%s.%03d' % (name, n)
        return out

    def new(self, name, *args, **options):
        item = self.make(self.unique(name), *args, **options)
        self.append(item)
        return item

    def get(self, name, default=None):
        return next((x for x in self if x.name == name), default)

    def __getitem__(self, key):
        if isinstance(key, str):
            found = self.get(key)
            if found is None:
                raise KeyError(key)
            return found
        return super().__getitem__(key)

    def __contains__(self, key):
        return self.get(key) is not None if isinstance(key, str) else super().__contains__(key)

    def remove(self, item, **_):
        super().remove(item)


# ---------------------------------------------------------------- material nodes

class Socket:
    def __init__(self, node, name, kind, value):
        self.node, self.name, self.type, self.default_value, self.links = node, name, kind, value, []


class Sockets(list):
    def __getitem__(self, key):
        if isinstance(key, str):
            for s in self:
                if s.name == key:
                    return s
            raise KeyError(key)
        return super().__getitem__(key)


def _sockets(node, spec):
    return Sockets(Socket(node, name, kind, list(value) if isinstance(value, tuple) else value) for name, kind, value in spec)


def V(name, value=0.0):
    return (name, 'VALUE', value)


def C(name, value=(0.8, 0.8, 0.8, 1.0)):
    return (name, 'RGBA', value)


def X(name, value=(0.0, 0.0, 0.0)):
    return (name, 'VECTOR', value)


def S(name):
    return (name, 'SHADER', None)


# type: (inputs, outputs)
NODES = {
    'ShaderNodeTexCoord': ([], [X('Generated'), X('Normal'), X('UV'), X('Object')]),
    'ShaderNodeTexNoise': ([X('Vector'), V('W'), V('Scale', 5.0), V('Detail', 2.0), V('Roughness', .5), V('Lacunarity', 2.0), V('Distortion')],
                           [V('Fac'), C('Color')]),
    'ShaderNodeMath': ([V('Value', .5), V('Value', .5), V('Value', .5)], [V('Value')]),
    'ShaderNodeVectorMath': ([X('Vector'), X('Vector'), X('Vector'), V('Scale', 1.0)], [X('Vector'), V('Value')]),
    'ShaderNodeSeparateXYZ': ([X('Vector')], [V('X'), V('Y'), V('Z')]),
    'ShaderNodeValToRGB': ([V('Fac', .5)], [C('Color'), V('Alpha')]),
    'ShaderNodeMapRange': ([V('Value', 1.0), V('From Min'), V('From Max', 1.0), V('To Min'), V('To Max', 1.0)], [V('Result')]),
    'ShaderNodeMix': ([V('Factor', .5), X('Factor'), V('A'), V('B'), X('A'), X('B'), C('A'), C('B')], [V('Result'), X('Result'), C('Result')]),
    'ShaderNodeBump': ([V('Strength', 1.0), V('Distance', 1.0), V('Filter Width', 1.0), V('Height', 1.0), X('Normal')], [X('Normal')]),
    'ShaderNodeBsdfPrincipled': ([C('Base Color'), V('Metallic'), V('Roughness', .5), V('IOR', 1.5), V('Alpha', 1.0), X('Normal'), V('Specular IOR Level', .5),
                                  C('Emission Color', (1.0, 1.0, 1.0, 1.0)), V('Emission Strength')], [('BSDF', 'SHADER', None)]),
    'ShaderNodeEmission': ([C('Color'), V('Strength', 1.0)], [('Emission', 'SHADER', None)]),
    'ShaderNodeOutputMaterial': ([('Surface', 'SHADER', None)], []),
    'ShaderNodeBackground': ([C('Color', (.05, .05, .05, 1.0)), V('Strength', 1.0)], [('Background', 'SHADER', None)]),
    'ShaderNodeAttribute': ([], [C('Color'), X('Vector'), V('Fac'), V('Alpha')]),
    'ShaderNodeNewGeometry': ([], [X('Position'), X('Normal'), X('Tangent'), X('True Normal'), X('Incoming'), X('Parametric'),
                                   V('Backfacing')]),
    'ShaderNodeObjectInfo': ([], [X('Location'), C('Color'), V('Alpha'), V('Object Index'), V('Material Index'), V('Random')]),
    'ShaderNodeMapping': ([X('Vector'), X('Location'), X('Rotation'), X('Scale', (1.0, 1.0, 1.0))], [X('Vector')]),
    'ShaderNodeTexBrick': ([X('Vector'), C('Color1'), C('Color2'), C('Mortar'), V('Scale', 5.0), V('Mortar Size', .02),
                            V('Mortar Smooth', .1), V('Bias'), V('Brick Width', .5), V('Row Height', .25)], [C('Color'), V('Fac')]),
    'ShaderNodeTexImage': ([X('Vector')], [C('Color'), V('Alpha')]),
    'ShaderNodeAmbientOcclusion': ([C('Color'), V('Distance', 1.0), X('Normal')], [C('Color'), V('AO')]),
    'ShaderNodeBevel': ([V('Radius', .05), X('Normal')], [X('Normal')]),
    'ShaderNodeMixShader': ([V('Fac', .5), S('Shader'), S('Shader')], [S('Shader')]),
    'ShaderNodeBsdfTransparent': ([C('Color', (1.0, 1.0, 1.0, 1.0))], [S('BSDF')]),
}
MATH_OPS = ('ADD', 'SUBTRACT', 'MULTIPLY', 'DIVIDE', 'POWER', 'ABSOLUTE', 'MINIMUM', 'MAXIMUM', 'SINE', 'LESS_THAN', 'GREATER_THAN', 'MULTIPLY_ADD')


class Node:
    @property
    def type(self):
        name = self.kind[len('ShaderNode'):]
        return ''.join('_' + c if i and c.isupper() else c for i, c in enumerate(name)).upper()

    def __init__(self, kind):
        if kind not in NODES:
            raise NotImplementedError('material node %s is not supported by the Sculta stand-in' % kind)
        inputs, outputs = NODES[kind]
        self.kind, self.inputs, self.outputs = kind, _sockets(self, inputs), _sockets(self, outputs)
        self.operation, self.data_type, self.interpolation_type, self.clamp = 'ADD', 'FLOAT', 'LINEAR', False
        self.blend_type, self.use_clamp, self.attribute_name, self.offset, self.samples = 'MIX', False, '', .5, 16
        self.image = None
        self.bl_rna = Bag(properties={'operation': Bag(enum_items=MATH_OPS)})
        if kind == 'ShaderNodeValToRGB':
            self.color_ramp = Bag(elements=[Bag(position=0.0, color=[0, 0, 0, 1]), Bag(position=1.0, color=[1, 1, 1, 1])])


class Nodes(list):
    def get(self, key, default=None):
        try:
            return self[key]
        except StopIteration:
            return default

    def new(self, kind):
        self.append(Node(kind))
        return self[-1]

    def __getitem__(self, key):
        if key == 'Principled BSDF':
            return next(n for n in self if n.kind == 'ShaderNodeBsdfPrincipled')
        if key == 'Background':
            return next(n for n in self if n.kind == 'ShaderNodeBackground')
        return super().__getitem__(key)


class Links:
    def new(self, source, target):
        if target.node is None:
            raise ValueError('link goes from an output to an input')
        target.links[:] = [Bag(from_socket=source, from_node=source.node)]


class Tree:
    def __init__(self, *kinds):
        self.nodes, self.links = Nodes(Node(k) for k in kinds), Links()


class Props:
    """Custom properties, as on any Blender ID block: ob['key']."""

    @property
    def _props(self):
        return self.__dict__.setdefault('props', {})

    def __getitem__(self, key):
        return self._props[key]

    def __setitem__(self, key, value):
        self._props[key] = value

    def __contains__(self, key):
        return key in self._props

    def get(self, key, default=None):
        return self._props.get(key, default)


class Material(Props):
    def __init__(self, name):
        self.name, self.node_tree = name, Tree('ShaderNodeBsdfPrincipled', 'ShaderNodeOutputMaterial')
        self.use_nodes = True

    @property
    def users(self):
        return sum(1 for me in data.meshes for m in me.materials if m is self)

    def copy(self):
        import copy
        twin = copy.deepcopy(self)
        twin.name = data.materials.unique(self.name)
        data.materials.append(twin)
        return twin


def _compile(material):
    """The `materials.NAME` entry of a sprite job."""
    nodes, seen = [], {}

    def emit(node):
        nodes.append(node)
        return {'n': len(nodes) - 1}

    def value(socket, vector=False):
        if not socket.links:
            v = socket.default_value
            return [float(c) for c in v[:3]] if isinstance(v, (list, tuple)) else float(v)
        out = socket.links[0].from_socket
        key = (id(out.node), out.name)
        if key not in seen:
            seen[key] = node_value(out)
        return seen[key]

    def node_value(out):
        n, i = out.node, out.node.inputs
        kind = n.kind[len('ShaderNode'):]
        if kind == 'TexCoord' and out.name == 'Object':
            return emit({'op': 'object'})
        if kind == 'Attribute' and out.name == 'Vector' and n.attribute_name in ('rest', 'panel'):
            rest = emit({'op': 'rest'})
            return rest if n.attribute_name == 'rest' else emit({'op': 'planar', 'a': rest})
        if kind == 'NewGeometry' and out.name in ('Position', 'Normal'):
            return emit({'op': out.name.lower()})
        if kind == 'ObjectInfo' and out.name == 'Location':
            return emit({'op': 'location'})
        if kind == 'Mapping':
            if i['Rotation'].links or any(i['Rotation'].default_value):
                raise NotImplementedError('a turned Mapping node is not supported')
            vector = value(i['Vector']) if i['Vector'].links else emit({'op': 'object'})
            scaled = emit({'op': 'vector_math', 'f': 'multiply', 'a': vector, 'b': value(i['Scale'])})
            return emit({'op': 'vector_math', 'f': 'add', 'a': scaled, 'b': value(i['Location'])})
        if kind == 'TexBrick' and out.name == 'Fac':
            vector = value(i['Vector']) if i['Vector'].links else emit({'op': 'object'})
            return emit({'op': 'brick', 'vector': vector, 'scale': value(i['Scale']), 'mortar': value(i['Mortar Size']),
                         'smooth': value(i['Mortar Smooth']), 'width': value(i['Brick Width']),
                         'height': value(i['Row Height']), 'offset': float(n.offset)})
        if kind == 'TexImage' and out.name == 'Color':
            vector = value(i['Vector']) if i['Vector'].links else emit({'op': 'object'})
            return emit({'op': 'image', 'vector': vector, 'path': n.image.save()})
        if kind == 'AmbientOcclusion' and out.name == 'AO':
            return emit({'op': 'occlusion', 'distance': value(i['Distance'])})
        if kind == 'Bevel':
            return emit({'op': 'rounded', 'radius': value(i['Radius'])})
        if kind == 'TexNoise' and out.name == 'Fac':
            vector = value(i['Vector']) if i['Vector'].links else emit({'op': 'object'})
            return emit({'op': 'noise', 'vector': vector, 'scale': value(i['Scale']), 'detail': value(i['Detail']),
                         'roughness': value(i['Roughness'])})
        if kind == 'Math':
            got = emit({'op': 'math', 'f': n.operation.lower(), 'a': value(i[0]), 'b': value(i[1]), 'c': value(i[2])})
            return emit({'op': 'map_range', 'a': got, 'from': [0, 1], 'to': [0, 1]}) if n.use_clamp else got
        if kind == 'VectorMath':
            return emit({'op': 'vector_math', 'f': n.operation.lower(), 'a': value(i[0]), 'b': value(i[1])})
        if kind == 'SeparateXYZ':
            return emit({'op': 'separate', 'a': value(i[0]), 'axis': 'XYZ'.index(out.name)})
        if kind == 'ValToRGB' and out.name == 'Color':
            stops = [[e.position, list(e.color[:3])] for e in n.color_ramp.elements]
            return emit({'op': 'ramp', 'a': value(i[0]), 'stops': stops})
        if kind == 'MapRange':
            return emit({'op': 'map_range', 'a': value(i['Value']), 'from': [value(i['From Min']), value(i['From Max'])],
                         'to': [value(i['To Min']), value(i['To Max'])], 'smooth': n.interpolation_type == 'SMOOTHSTEP'})
        if kind == 'Mix' and n.data_type == 'RGBA':
            colors = [s for s in i if s.type == 'RGBA']
            a, b = value(colors[0]), value(colors[1])
            if n.blend_type == 'MULTIPLY':
                b = emit({'op': 'vector_math', 'f': 'multiply', 'a': a, 'b': b})
            elif n.blend_type != 'MIX':
                raise NotImplementedError('Mix blend %s is not supported' % n.blend_type)
            return emit({'op': 'mix', 'factor': value(i['Factor']), 'a': a, 'b': b})
        raise NotImplementedError('material node %s.%s is not supported' % (kind, out.name))

    tree = material.node_tree.nodes
    output = next((n for n in tree if n.kind == 'ShaderNodeOutputMaterial' and n.inputs[0].links), None)
    emitter = output.inputs[0].links[0].from_socket.node if output else None
    out = {'team': material.name.startswith('team') or material.name == 'mask_on'}
    clear = None
    if emitter is not None and emitter.kind == 'ShaderNodeMixShader':
        fac, first, second = emitter.inputs[0], emitter.inputs[1], emitter.inputs[2]
        if not second.links or second.links[0].from_socket.node.kind != 'ShaderNodeBsdfTransparent':
            raise NotImplementedError('a Mix Shader may only fade to transparent')
        clear = value(fac)
        emitter = first.links[0].from_socket.node
    if emitter is not None and emitter.kind == 'ShaderNodeEmission':
        out.update(base=[0, 0, 0], emission=value(emitter.inputs['Color']))
    else:
        p = tree['Principled BSDF']
        out.update(base=value(p.inputs['Base Color']), roughness=value(p.inputs['Roughness']), metallic=value(p.inputs['Metallic']),
                   specular=value(p.inputs['Specular IOR Level']))
        strength = p.inputs['Emission Strength'].default_value
        if strength:
            out['emission'] = [c * strength for c in p.inputs['Emission Color'].default_value[:3]]
        alpha = p.inputs['Alpha']
        if alpha.links or alpha.default_value < 1:
            out['alpha'] = value(alpha)
        if p.inputs['Normal'].links:
            bump = p.inputs['Normal'].links[0].from_socket.node
            if bump.kind != 'ShaderNodeBump':
                raise NotImplementedError('only a Bump node may feed the normal')
            out['bump'] = {'height': value(bump.inputs['Height']), 'strength': value(bump.inputs['Strength']),
                           'distance': value(bump.inputs['Distance'])}
    if clear is not None:
        kept = emit({'op': 'math', 'f': 'subtract', 'a': 1.0, 'b': clear})
        if 'alpha' in out:
            kept = emit({'op': 'math', 'f': 'multiply', 'a': kept, 'b': out['alpha']})
        out['alpha'] = kept
    out['nodes'] = nodes
    return out


# ---------------------------------------------------------------- meshes and objects

class Elements(list):
    """Mesh vertices: a list with Blender's bulk read."""

    def foreach_get(self, name, out):
        flat = []
        for item in self:
            value = getattr(item, name)
            flat.extend(value) if hasattr(value, '__len__') else flat.append(value)
        out[:] = flat


class Vertex:
    def __init__(self, mesh, co):
        self.mesh, self._co = mesh, Vector(co)

    @property
    def co(self):
        return self._co

    @co.setter
    def co(self, value):
        self._co, self.mesh.normals = Vector(value), None

    @property
    def normal(self):
        """The faces' normals around it, weighted by the corner's angle, as in Blender."""
        if self.mesh.normals is None:
            total = [Vector((0, 0, 0)) for _ in self.mesh.vertices]
            for p in self.mesh.polygons:
                n, ring = p.normal, p.vertices
                for i, v in enumerate(ring):
                    here = self.mesh.vertices[v].co
                    one = self.mesh.vertices[ring[i - 1]].co - here
                    two = self.mesh.vertices[ring[(i + 1) % len(ring)]].co - here
                    if one.length_squared and two.length_squared:
                        total[v] += n * one.angle(two)
            self.mesh.normals = {id(vertex): n.normalized() for vertex, n in zip(self.mesh.vertices, total)}
        return self.mesh.normals[id(self)]


class Polygon:
    def __init__(self, mesh, vertices, start):
        self.index = len(mesh.polygons)
        self.mesh, self.vertices, self.use_smooth, self.material_index = mesh, vertices, False, 0
        self.loop_indices = range(start, start + len(vertices))

    @property
    def center(self):
        return sum((self.mesh.vertices[v].co for v in self.vertices), Vector((0, 0, 0))) / len(self.vertices)

    @property
    def normal(self):
        co = [self.mesh.vertices[v].co for v in self.vertices]
        n = Vector((0, 0, 0))
        for a, b in zip(co, co[1:] + co[:1]):
            n += a.cross(b)
        return n.normalized()


class Attributes(dict):
    def new(self, name, type, domain):
        values = []
        self[name] = Bag(data=Bag(values=values, foreach_set=lambda _, numbers: values.__setitem__(slice(None), numbers)))
        return self[name]


class Mesh:
    def __init__(self, name):
        self.name, self.vertices, self.polygons, self.materials = name, [], [], []
        self.loops, self.attributes = [], Attributes()

    def from_pydata(self, verts, edges, faces):
        self.vertices = Elements(Vertex(self, v) for v in verts)
        self.normals = None
        self.polygons, self.loops = [], []
        for f in faces:
            self.polygons.append(Polygon(self, list(f), len(self.loops)))
            self.loops.extend(Bag(vertex_index=v) for v in f)

    def update(self):
        pass


class Modifiers(list):
    def new(self, name, kind):
        if kind not in ('BEVEL', 'EDGE_SPLIT', 'REMESH', 'SMOOTH'):
            raise NotImplementedError('modifier %s is not supported' % kind)
        self.append(Bag(name=name, type=kind, width=0.0, segments=1, limit_method='NONE', split_angle=math.radians(30),
                        mode='VOXEL', voxel_size=.1, use_smooth_shade=False, iterations=1, factor=.5))
        return self[-1]


class Object(Props):
    def __init__(self, name, what=None):
        self.name, self.data = name, what
        self.type = 'MESH' if isinstance(what, Mesh) else 'EMPTY' if what is None else what.kind
        self.location, self.scale = Vector((0, 0, 0)), Vector((1, 1, 1))
        self.rotation_mode, self.rotation_euler, self.rotation_quaternion = 'XYZ', Euler((0, 0, 0)), Quaternion()
        self.parent, self.matrix_parent_inverse = None, Matrix.Identity(4)
        self.modifiers = Modifiers()
        self.visible_camera, self.visible_shadow, self.hide_render, self.is_shadow_catcher = True, True, False, False

    def __setattr__(self, key, value):
        if key in ('location', 'scale'):
            value = Vector(value)
        elif key == 'rotation_euler':
            value = Euler(value, value.order if isinstance(value, Euler) else 'XYZ')
        elif key == 'rotation_quaternion':
            value = Quaternion(value)
        object.__setattr__(self, key, value)

    @property
    def matrix_world(self):
        turn = self.rotation_quaternion if self.rotation_mode == 'QUATERNION' else self.rotation_euler
        own = Matrix.LocRotScale(self.location, turn, self.scale)
        return self.parent.matrix_world @ self.matrix_parent_inverse @ own if self.parent else own

    @matrix_world.setter
    def matrix_world(self, m):
        if self.parent:
            m = (self.parent.matrix_world @ self.matrix_parent_inverse).inverted() @ m
        loc, rot, size = Matrix(m).decompose()
        self.location, self.scale = loc, size
        if self.rotation_mode == 'QUATERNION':
            self.rotation_quaternion = rot
        else:
            self.rotation_euler = rot.to_euler(self.rotation_mode)

    @property
    def bound_box(self):
        cos = [v.co for v in self.data.vertices] or [Vector((0, 0, 0))]
        lo, hi = [min(c[i] for c in cos) for i in range(3)], [max(c[i] for c in cos) for i in range(3)]
        return [(x, y, z) for x in (lo[0], hi[0]) for y in (lo[1], hi[1]) for z in (lo[2], hi[2])]

    @property
    def children(self):
        return [o for o in data.objects if o.parent is self]

    @property
    def children_recursive(self):
        out = []
        for child in self.children:
            out += [child] + child.children_recursive
        return out

    def select_set(self, state):
        self.selected = state

    def copy(self):
        """As in Blender: a new object that shares the mesh, not yet in any collection."""
        import copy
        twin = copy.copy(self)
        for key in ('location', 'scale', 'rotation_euler', 'rotation_quaternion', 'matrix_parent_inverse'):
            object.__setattr__(twin, key, getattr(self, key).copy())
        twin.modifiers = Modifiers(copy.copy(m) for m in self.modifiers)
        object.__setattr__(twin, 'props', dict(self._props))
        twin.name = data.objects.unique(self.name)
        data.objects.append(twin)
        return twin


class Light:
    kind = 'LIGHT'

    def __init__(self, name, type_):
        self.name, self.type, self.energy, self.angle, self.color = name, type_, 1.0, 0.0, (1, 1, 1)


class Camera:
    kind = 'CAMERA'

    def __init__(self, name):
        self.name, self.type, self.sensor_fit, self.ortho_scale, self.clip_end = name, 'PERSP', 'AUTO', 6.0, 1000.0


class World:
    def __init__(self, name):
        self.name, self.node_tree, self.use_nodes = name, Tree('ShaderNodeBackground'), True


class Linker(list):
    def get(self, name, default=None):
        return next((x for x in self if x.name == name), default)

    def __contains__(self, key):
        return self.get(key) is not None if isinstance(key, str) else super().__contains__(key)

    def link(self, ob):
        self.append(ob)

    def unlink(self, ob):
        self.remove(ob)


class Image:
    """`bpy.data.images`: pixels as Blender holds them, bottom row first, RGBA 0..1."""

    def __init__(self, name, width, height, **_):
        self.name, self.size = name, (width, height)
        self.pixels = Bag(foreach_set=lambda values: setattr(self, 'values', list(values)))
        self.path = None

    def pack(self):
        pass

    def save(self):
        if self.path is None:
            from PIL import Image as Picture
            w, h = self.size
            raw = bytes(int(max(0, min(1, v)) * 255 + .5) for v in self.values)
            fd, self.path = tempfile.mkstemp(prefix='sculta-image-', suffix='.png')
            os.close(fd)
            Picture.frombytes('RGBA', (w, h), raw).transpose(Picture.Transpose.FLIP_TOP_BOTTOM).save(self.path)
        return self.path


class Data:
    def __init__(self):
        self.objects, self.meshes = Named(Object), Named(Mesh)
        self.images = Named(Image)
        self.materials, self.worlds = Named(Material), Named(World)
        self.cameras, self.lights = Named(Camera), Named(Light)

        def remove(ob, **_):
            list.remove(self.objects, ob)
            if ob in context.scene.collection.objects:
                context.scene.collection.objects.remove(ob)
        self.objects.remove = remove


class Collection:
    def __init__(self):
        self.objects = Linker()

    @property
    def all_objects(self):
        return self.objects


class Scene(Props):
    def __init__(self):
        self.collection = Collection()
        self.render = Bag(filepath='', resolution_x=0, resolution_y=0, pixel_aspect_x=1.0, pixel_aspect_y=1.0,
                          image_settings=Bag(), resolution_percentage=100, use_border=False, use_crop_to_border=False,
                          border_min_x=0.0, border_max_x=1.0, border_min_y=0.0, border_max_y=1.0)
        self.cycles, self.view_settings, self.camera, self.world = Bag(samples=64, max_bounces=4), Bag(), None, None

    @property
    def objects(self):
        return self.collection.objects

    def update_tag(self):
        pass


class Context:
    def __init__(self):
        self.scene, self.object = Scene(), None
        self.collection = self.scene.collection
        self.view_layer = Bag(update=lambda: None, objects=Bag(active=None))


data, context = None, None


def _reset(use_empty=False):
    global data, context
    context = Context()
    data = Data()


_reset()


# ---------------------------------------------------------------- operators

def _icospheres():
    """Blender's ico spheres, subdivisions 1 to 4, in its own vertex order: recipes that roughen a ball
    with seeded random numbers, vertex by vertex, then get the same shape. icosphere.bin holds them
    (zlib; per level: vertex and triangle count, int16 unit positions, uint16 corners)."""
    with open(os.path.join(os.path.dirname(__file__), 'icosphere.bin'), 'rb') as f:
        raw, at, out = zlib.decompress(f.read()), 0, []
    while at < len(raw):
        n, m = struct.unpack_from('<HH', raw, at)
        co = struct.unpack_from('<%dh' % (3 * n), raw, at + 4)
        corners = struct.unpack_from('<%dH' % (3 * m), raw, at + 4 + 6 * n)
        at += 4 + 6 * n + 6 * m
        out.append(([Vector(co[i:i + 3]).normalized() for i in range(0, 3 * n, 3)],
                    [corners[i:i + 3] for i in range(0, 3 * m, 3)]))
    return out


ICOSPHERES = []


def _icosphere(subdivisions=2, radius=1.0, location=(0, 0, 0)):
    if not ICOSPHERES:
        ICOSPHERES.extend(_icospheres())
    if not 1 <= subdivisions <= len(ICOSPHERES):
        raise NotImplementedError('ico sphere subdivisions 1 to %d' % len(ICOSPHERES))
    verts, faces = ICOSPHERES[subdivisions - 1]
    _add([v * radius for v in verts], faces, location)


def _plane(size=2.0, location=(0, 0, 0)):
    h = size / 2
    _add([(-h, -h, 0), (h, -h, 0), (h, h, 0), (-h, h, 0)], [(0, 1, 2, 3)], location)
    context.object.data.wide_plane = size >= 50


def _circle(vertices=32, radius=1.0, location=(0, 0, 0), fill_type='NOTHING'):
    ring = [(radius * math.cos(a), radius * math.sin(a), 0) for a in
            (i * 2 * math.pi / vertices for i in range(vertices))]
    _add(ring, [tuple(range(vertices))] if fill_type != 'NOTHING' else [], location)


def _select_all(action='SELECT'):
    for ob in context.scene.objects:
        ob.selected = action == 'SELECT'


def _transform_apply(location=True, rotation=True, scale=True):
    if not (location and rotation and scale):
        raise NotImplementedError('transform_apply applies all of location, rotation and scale')
    for ob in context.scene.objects:
        if ob.__dict__.get('selected') and ob.type == 'MESH':
            m = ob.matrix_world
            for v in ob.data.vertices:
                v.co = m @ v.co
            ob.location, ob.rotation_euler, ob.scale = (0, 0, 0), (0, 0, 0), (1, 1, 1)


def _join():
    into = context.view_layer.objects.active
    verts = [v.co.copy() for v in into.data.vertices]
    faces = [list(p.vertices) for p in into.data.polygons]
    back = into.matrix_world.inverted()
    for ob in [o for o in context.scene.objects if o.__dict__.get('selected') and o is not into and o.type == 'MESH']:
        start, m = len(verts), back @ ob.matrix_world
        verts += [m @ v.co for v in ob.data.vertices]
        faces += [[start + v for v in p.vertices] for p in ob.data.polygons]
        data.objects.remove(ob)
    into.data.from_pydata(verts, [], faces)


def _add(verts, faces, location):
    me = data.meshes.new('mesh')
    me.from_pydata(verts, [], faces)
    ob = data.objects.new('object', me)
    ob.location = location
    context.collection.objects.link(ob)
    context.object = ob


def _job():
    s = context.scene
    w, h = s.render.resolution_x, s.render.resolution_y
    cam, lens = s.camera, s.camera.data
    if lens.type != 'ORTHO' or cam.rotation_euler.y or cam.rotation_euler.z:
        raise NotImplementedError('only an orthographic camera tilted about X is supported')
    ppu = (w if lens.sensor_fit != 'VERTICAL' else h) / lens.ortho_scale
    aspect = s.render.pixel_aspect_x / s.render.pixel_aspect_y
    seen = cam.matrix_world.inverted() @ Vector((0, 0, 0))
    lamps = [o for o in s.objects if o.type == 'LIGHT']
    if len(lamps) != 1 or lamps[0].data.type != 'SUN':
        raise NotImplementedError('exactly one sun is supported')
    sun = lamps[0]
    toward = sun.matrix_world.to_3x3() @ Vector((0, 0, -1))
    sky = s.world.node_tree.nodes['Background']
    return dict(
        width=w, height=h,
        camera=dict(px_per_unit=ppu, elevation=90 - math.degrees(cam.rotation_euler.x), pixel_aspect=aspect,
                    anchor=[w / 2 + seen.x * ppu, h / 2 - seen.y * ppu * aspect]),
        sun=dict(dir=list(toward), energy=sun.data.energy, color=list(sun.data.color), angle=math.degrees(sun.data.angle)),
        world=dict(color=list(sky.inputs[0].default_value[:3]), strength=sky.inputs[1].default_value),
        bounces=s.cycles.max_bounces, materials={}, objects=[])


def _rest(me):
    """The `rest` attribute as a matrix from the object's coordinates: it was written as one (rest = M @ co)."""
    import numpy
    co = numpy.array([[*v.co, 1.0] for v in me.vertices])
    rest = numpy.array(me.attributes['rest'].data.values).reshape(len(co), 3)
    m = numpy.linalg.lstsq(co, rest, rcond=None)[0].T
    return [float(c) for c in m.ravel()] + [0.0, 0.0, 0.0, 1.0]


def _view(job, r):
    """Blender's resolution percentage and render border."""
    k = r.resolution_percentage / 100
    if k != 1:
        job['width'], job['height'] = int(job['width'] * k), int(job['height'] * k)
        cam = job['camera']
        cam['px_per_unit'] *= k
        cam['anchor'] = [c * k for c in cam['anchor']]
    if r.use_border:
        w, h = job['width'], job['height']
        # As Blender: the edges are cut off to whole pixels, counted from the bottom up.
        job['border'] = [int(r.border_min_x * w), h - int(r.border_max_y * h),
                         int(r.border_max_x * w), h - int(r.border_min_y * h)]


def _render(write_still=False):
    s = context.scene
    job = _job()
    catching = any(o.is_shadow_catcher for o in s.objects)
    catchers = [o for o in s.objects if o.type == 'MESH' and o.is_shadow_catcher and not o.hide_render]
    # A lone wide plane under everything is the renderer's own ground; other catchers go along as objects.
    ground = all(o.data.__dict__.get('wide_plane') for o in catchers)
    meshes = [o for o in s.objects if o.type == 'MESH' and not o.hide_render and o.data.polygons
              and not (ground and o.is_shadow_catcher)]
    for ob in meshes:
        me = ob.data
        if not me.materials:                                  # Blender's default: a light grey Principled
            me.materials.append(data.materials.get('default') or data.materials.new('default'))
        for m in me.materials:
            if m.name not in job['materials']:
                job['materials'][m.name] = _compile(m)
        m = me.materials[0]
        entry = dict(material=m.name, matrix=[c for row in ob.matrix_world for c in row],
                     verts=[list(v.co) for v in me.vertices], faces=[p.vertices for p in me.polygons],
                     smooth=any(p.use_smooth for p in me.polygons), shadow=ob.visible_shadow)
        if not (ob.visible_camera or (catching and ground)):
            entry['camera'] = False
        if len(me.materials) > 1 and any(p.material_index for p in me.polygons):
            entry['slots'] = [other.name for other in me.materials[1:]]
            entry['face_slot'] = [p.material_index for p in me.polygons]
        if getattr(ob, 'is_holdout', False):
            entry['holdout'] = True
        if ob.is_shadow_catcher:
            entry['catcher'] = True
        if 'rest' in me.attributes:
            entry['rest'] = _rest(me)
        for mod in ob.modifiers:
            if mod.type == 'BEVEL':
                entry['bevel'] = mod.width
            elif mod.type == 'REMESH':
                entry['remesh'] = {'voxel': mod.voxel_size}
                entry['smooth'] = mod.use_smooth_shade
            elif mod.type == 'SMOOTH':
                entry['remesh'].update(iterations=mod.iterations, factor=mod.factor)
            else:
                entry['split'] = math.degrees(mod.split_angle)
        job['objects'].append(entry)
    _view(job, s.render)
    mask = any(name in ('mask_on', 'mask_off') for name in job['materials'])
    target = os.path.abspath(s.render.filepath)
    factor = float(os.environ.get('SCULTA_SPP', '1'))
    spp = max(1, int(s.cycles.samples * factor))
    if catching:
        job.update(shadow=target, samples=spp, shadow_samples=int(max(32, spp) * min(factor, 1)))
    elif mask:
        job.update(team=target, samples=max(16, spp))
    else:
        job.update(picture=target, samples=spp)
    keep = os.environ.get('SCULTA_JOBS')
    folder = keep or tempfile.mkdtemp(prefix='sculta-')
    os.makedirs(folder, exist_ok=True)
    path = os.path.join(folder, os.path.basename(target)[:-4] + '.json')
    with open(path, 'w') as f:
        json.dump(job, f)
    program = os.environ.get('SCULTA') or shutil.which('sculta')
    if not program:
        raise RuntimeError('set SCULTA to the sculta binary')
    try:
        subprocess.run([program, 'sprite', path], check=True)
        if 'border' in job and s.render.use_crop_to_border:
            from PIL import Image as Picture
            Picture.open(target).crop(job['border']).save(target)
    finally:
        if not keep:
            shutil.rmtree(folder, ignore_errors=True)


def _nothing(*args, **kwargs):
    return {'FINISHED'}


types = SimpleNamespace(NodeSocket=Socket)


ops = SimpleNamespace(
    wm=SimpleNamespace(read_factory_settings=lambda use_empty=False: _reset(use_empty)),
    object=SimpleNamespace(mode_set=_nothing, select_all=_select_all, transform_apply=_transform_apply, join=_join),
    # Winding is left as written: the renderer shades whichever side a ray meets.
    mesh=SimpleNamespace(select_all=_nothing, normals_make_consistent=_nothing,
                         primitive_ico_sphere_add=_icosphere, primitive_plane_add=_plane, primitive_circle_add=_circle),
    render=SimpleNamespace(render=_render))
