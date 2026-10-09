// The one entry point `src/lib.rs` calls: HDiffPatch's single-stream patch
// (`hdiffz -SD`, "HDIFFSF20") over caller-supplied streams, single-threaded,
// with zstd as the only decompressor. build.rs compiles it with the vendored
// patch core (`vendor/HDiffPatch`, v5.1.3) and zstd-sys's headers.

#include <errno.h> // the plugin header's LOG_ERRNO
#include <stdint.h>
#include <stdlib.h>

#include "libHDiffPatch/HPatch/patch.h"
#define _CompressPlugin_zstd
#include "decompress_plugin_demo.h"

// `src/lib.rs` mirrors these (`Input`, `Output`).
typedef struct {
	void *ctx;
	uint64_t size;
	// Fills `len` bytes at `pos`; nonzero on success.
	int (*read)(void *ctx, uint64_t pos, unsigned char *out, size_t len);
} stencil_hpatch_input;

typedef struct {
	void *ctx;
	// Takes `len` bytes for `pos` (writes come in order); nonzero on success.
	int (*write)(void *ctx, uint64_t pos, const unsigned char *data, size_t len);
} stencil_hpatch_output;

enum {
	STENCIL_HPATCH_OK = 0,
	// The patch is damaged, does not fit the old data, or a stream failed.
	STENCIL_HPATCH_FAILED = 1,
	// The patch is compressed with something other than zstd.
	STENCIL_HPATCH_UNSUPPORTED = 2,
	// The patch cache could not be allocated.
	STENCIL_HPATCH_NO_MEMORY = 3,
};

// hpatchz's sizes: the cache it prefers beyond the step memory, and the least
// it takes.
#define CACHE_BETTER ((size_t)1 << 23)
#define CACHE_MIN (hpatch_kStreamCacheSize * 8)

typedef struct {
	sspatch_listener_t base;
	int status;
	uint64_t new_size;
} listener_t;

static hpatch_BOOL read_input(const hpatch_TStreamInput *stream, hpatch_StreamPos_t pos,
                              unsigned char *out, unsigned char *out_end) {
	const stencil_hpatch_input *input = (const stencil_hpatch_input *)stream->streamImport;
	return input->read(input->ctx, pos, out, (size_t)(out_end - out)) ? hpatch_TRUE : hpatch_FALSE;
}

static hpatch_BOOL write_output(const hpatch_TStreamOutput *stream, hpatch_StreamPos_t pos,
                                const unsigned char *data, const unsigned char *data_end) {
	const stencil_hpatch_output *output = (const stencil_hpatch_output *)stream->streamImport;
	return output->write(output->ctx, pos, data, (size_t)(data_end - data)) ? hpatch_TRUE
	                                                                       : hpatch_FALSE;
}

static hpatch_BOOL on_diff_info(sspatch_listener_t *base, const hpatch_singleCompressedDiffInfo *info,
                                hpatch_TDecompress **out_decompress, unsigned char **out_cache,
                                unsigned char **out_cache_end) {
	listener_t *self = (listener_t *)base;
	size_t step, size;
	unsigned char *cache = 0;
	self->new_size = info->newDataSize;
	if (info->compressedSize > 0) {
		if (!zstdDecompressPlugin.is_can_open(info->compressType)) {
			self->status = STENCIL_HPATCH_UNSUPPORTED;
			return hpatch_FALSE;
		}
		*out_decompress = &zstdDecompressPlugin;
	} else {
		*out_decompress = 0;
	}
	step = (size_t)info->stepMemSize;
	if ((hpatch_StreamPos_t)step != info->stepMemSize || step > SIZE_MAX - CACHE_BETTER) {
		self->status = STENCIL_HPATCH_NO_MEMORY;
		return hpatch_FALSE;
	}
	// As hpatchz: the better size, halved down to the least on failure.
	size = step + CACHE_BETTER;
	for (;;) {
		cache = (unsigned char *)malloc(size);
		if (cache || size == step + CACHE_MIN) break;
		size = step + ((size - step) >> 1);
		if (size < step + CACHE_MIN) size = step + CACHE_MIN;
	}
	if (!cache) {
		self->status = STENCIL_HPATCH_NO_MEMORY;
		return hpatch_FALSE;
	}
	*out_cache = cache;
	*out_cache_end = cache + size;
	return hpatch_TRUE;
}

static void on_patch_finish(sspatch_listener_t *base, unsigned char *cache,
                            unsigned char *cache_end) {
	(void)base;
	(void)cache_end;
	free(cache);
}

// Applies the single-stream patch `diff` to `old`, writing the result to
// `out`; its size goes to `new_size`.
int stencil_hpatch_apply(const stencil_hpatch_input *old, const stencil_hpatch_input *diff,
                         const stencil_hpatch_output *out, uint64_t *new_size) {
	hpatch_TStreamInput old_stream, diff_stream;
	hpatch_TStreamOutput out_stream;
	listener_t listener;
	hpatch_BOOL ok;

	old_stream.streamImport = (void *)old;
	old_stream.streamSize = old->size;
	old_stream.read = read_input;
	old_stream._private_reserved = 0;

	diff_stream.streamImport = (void *)diff;
	diff_stream.streamSize = diff->size;
	diff_stream.read = read_input;
	diff_stream._private_reserved = 0;

	// Any size the patch names: the caller checks the result.
	out_stream.streamImport = (void *)out;
	out_stream.streamSize = ~(hpatch_StreamPos_t)0;
	out_stream.read_writed = 0;
	out_stream.write = write_output;

	listener.base.import = 0;
	listener.base.onDiffInfo = on_diff_info;
	listener.base.onPatchFinish = on_patch_finish;
	listener.status = STENCIL_HPATCH_OK;
	listener.new_size = 0;

	ok = patch_single_stream(&listener.base, &out_stream, &old_stream, &diff_stream, 0, 0, 1);
	*new_size = listener.new_size;
	if (ok) return STENCIL_HPATCH_OK;
	return listener.status != STENCIL_HPATCH_OK ? listener.status : STENCIL_HPATCH_FAILED;
}
