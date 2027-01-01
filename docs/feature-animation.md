# The feature-animation look

Rounded, big-eyed, softly lit characters in the manner of a modern animated feature. Photoreal is a way to
*render*; low-poly is a way to *model*. This is mostly a way to **design, light and pose**, rendered by the
[photoreal](shot.md) path tracer. Characters can come from any modeller, or from a script that writes GLB files
with one morph target per pose (a clip fades one into the next).

## Faces

These are what separates appealing from unsettling, roughly in order of how much they matter.

| Do | Because |
|---|---|
| Set eyes *into* folds of skin: raise the skin round each eyeball, then cut an almond out of it for the lids to slide under | Lids that sit on the face as separate shells look like goggles |
| Keep each eyeball near a quarter of the head's width | Bigger reads as a doll |
| Let the upper lid just touch the iris | White above the iris is fear; a lid across the pupil is boredom |
| Keep eyes level: 2 degrees of slant, not 7 | Slant with high cheekbones reads as an elf |
| Round the cheeks *low*, beside the mouth, and blend the jaw widely | A child's cheeks are fat, not bone |
| Short nose, small soft chin, eyes at mid-height | A long nose and drawn chin add ten years |
| Cut the mouth open: split the mesh along the lip line and give it lips that roll in, teeth and a tongue | A mouth pressed into a closed surface smears when it opens |
| Refine the mesh round mouth and eyes (about 1.5 mm on a 25 cm head), and keep the rest coarse | Steps in the mesh show as blotches on skin |
| Hair in big tapered locks, grooved along their length, darker at the root | Fine strands on a stylised head read as felt, and cost more to render |
| Leave `freckles`, `flush`, `pore_depth` at or near 0 and paint cheeks by vertex colour | Skin detail meant for real faces looks like a rash on a simple one |

`skin.scatter` of about `[.006, .0022, .0012]` (metres, for a head 25 cm wide) keeps the glow without wax.

## Light

- **Follow the head** with three lamps: a warm key about 0.8 m from the face, beside the camera and a little above
  (`radius` .3 or more, so shadows stay soft); a cooler fill across from it at 40%; a small rim from behind at 90%.
- A glowing creature must not be the key. Tint the face's key warm and make it the stronger of the two, or skin
  turns the creature's colour.
- Haze picks up every lamp. Halve the key in a hazy set, or the face goes milky.
- Paint stars and a moon into the backdrop picture. Tiny glowing shapes only make noise.
- Water with `roughness` near .13 gives broad, calm glints; much lower sparkles from frame to frame.

## Movement

- Eyes move first, the head follows two or three frames later, the body after that.
- Let limbs follow with a spring, so they overshoot and settle; keep every hold slightly alive (breath, drift).
- Turn faces and creatures to within 30 degrees of the camera, even when they talk to each other.
- No blinks in the last ten frames, or the still that people see looks cross.
- Grip things by going *over* their edge. Check thin things (cuffs, wings, cloth) from close up at the frames where
  something passes through them, not only at the ends of the move.

## Cost, and small files

| Setting | Use |
|---|---|
| `photoreal.poses: 4` | Half the poses traced over the shutter; soft motion blur hides the difference |
| `samples: 14`, `bounces: 4`, `clamp: 4` | Enough for a vertical social clip |
| Render at 540x960 and enlarge with ffmpeg | Under half the time of 720x1280 |

```bash
ffmpeg -framerate 24 -i f_%04d.png -vf "hqdn3d=2:1.5:4:4,scale=720:1280:flags=lanczos,unsharp=3:3:.35" \
  -c:v libx264 -preset veryslow -crf 20 -pix_fmt yuv420p -movflags +faststart clip.mp4
```

The light denoise is what keeps files small: grain is the most expensive thing to encode. Six to eight seconds come
to one to three megabytes, which a repository can hold.

Judge a cast on a line-up first: every character side by side on a plain set, neutral and laughing. Do it again after
every change to a shared face, before baking any scene.
