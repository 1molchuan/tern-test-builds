// The built-in paints of the primitive pipelines (gradients, meshes, SVG
// gradients). Appended to prim.wgsl.

fn paint_main(pr: Prim, p: vec2f, fp: vec2f) -> vec4f {
	return gradient(pr.paint, p, fp);
}
