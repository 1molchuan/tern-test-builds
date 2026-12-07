// The built-in gradients and meshes of the primitive pipelines; appended to prim.wgsl.

fn paint_main(pr: Prim, p: vec2f, fp: vec2f) -> vec4f {
	return gradient(pr.paint, p, fp);
}
