// The serial worker submits one frame at a time. VT copies its output
// handler, which holds only that frame's completion channel.
#include <dispatch/dispatch.h>
#include <VideoToolbox/VideoToolbox.h>
#include <stdlib.h>
#include <string.h>

typedef struct {
	VTCompressionSessionRef session;
	CVPixelBufferPoolRef pool;
	int64_t index;
} Encoder;

static CFDictionaryRef property(CFStringRef key, CFTypeRef value) {
	return CFDictionaryCreate(NULL, (const void **)&key, &value, 1,
		&kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks);
}

static bool number(VTSessionRef session, CFStringRef key, int value) {
	CFNumberRef n = CFNumberCreate(NULL, kCFNumberIntType, &value);
	OSStatus status = VTSessionSetProperty(session, key, n);
	CFRelease(n);
	return status == noErr;
}

static void destroy_encoder(Encoder *encoder) {
	if (encoder->session) {
		VTCompressionSessionInvalidate(encoder->session);
		CFRelease(encoder->session);
	}
	if (encoder->pool) CFRelease(encoder->pool);
	free(encoder);
}

// Invalidation can wait for outstanding work. Keep it off the session loop.
void screen_encoder_free(Encoder *encoder) {
	dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
		destroy_encoder(encoder);
	});
}

Encoder *screen_encoder_new(int width, int height, int bitrate) {
	Encoder *encoder = calloc(1, sizeof(Encoder));
	if (!encoder) return NULL;
	int pixel = kCVPixelFormatType_32BGRA;
	const void *keys[] = { kCVPixelBufferPixelFormatTypeKey, kCVPixelBufferWidthKey, kCVPixelBufferHeightKey };
	const void *values[] = { CFNumberCreate(NULL, kCFNumberIntType, &pixel),
		CFNumberCreate(NULL, kCFNumberIntType, &width), CFNumberCreate(NULL, kCFNumberIntType, &height) };
	CFDictionaryRef attrs = CFDictionaryCreate(NULL, keys, values, 3,
		&kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks);
	CVReturn result = CVPixelBufferPoolCreate(NULL, NULL, attrs, &encoder->pool);
	CFRelease(attrs);
	for (int i = 0; i < 3; i++) CFRelease(values[i]);
	if (result) {
		destroy_encoder(encoder);
		return NULL;
	}
	CFMutableDictionaryRef spec = CFDictionaryCreateMutable(NULL, 0,
		&kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks);
	CFDictionarySetValue(spec, kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder, kCFBooleanTrue);
	// Null before macOS 11.3. `__builtin_available` would need compiler-rt,
	// which cross builds from Linux link without.
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wunguarded-availability-new"
	if (&kVTVideoEncoderSpecification_EnableLowLatencyRateControl != NULL)
		CFDictionarySetValue(spec, kVTVideoEncoderSpecification_EnableLowLatencyRateControl, kCFBooleanTrue);
#pragma clang diagnostic pop
	OSStatus status = VTCompressionSessionCreate(NULL, width, height, kCMVideoCodecType_H264,
		spec, NULL, NULL, NULL, NULL, &encoder->session);
	CFRelease(spec);
	VTCompressionSessionRef s = encoder->session;
	if (status || !s ||
		VTSessionSetProperty(s, kVTCompressionPropertyKey_RealTime, kCFBooleanTrue) ||
		VTSessionSetProperty(s, kVTCompressionPropertyKey_AllowFrameReordering, kCFBooleanFalse) ||
		!number(s, kVTCompressionPropertyKey_AverageBitRate, bitrate) ||
		!number(s, kVTCompressionPropertyKey_ExpectedFrameRate, 30) ||
		!number(s, kVTCompressionPropertyKey_MaxKeyFrameInterval, 60) ||
		VTCompressionSessionPrepareToEncodeFrames(s)) {
		destroy_encoder(encoder);
		return NULL;
	}
	return encoder;
}

bool screen_encode(Encoder *encoder, const uint8_t *src, size_t stride,
		int width, int height, void (^done)(CMSampleBufferRef)) {
	CVPixelBufferRef image = NULL;
	if (CVPixelBufferPoolCreatePixelBuffer(NULL, encoder->pool, &image))
		return false;
	if (CVPixelBufferLockBaseAddress(image, 0)) {
		CFRelease(image);
		return false;
	}
	uint8_t *base = CVPixelBufferGetBaseAddress(image);
	size_t pitch = CVPixelBufferGetBytesPerRow(image);
	for (int y = 0; y < height; ++y)
		memcpy(base + y * pitch, src + y * stride, width * 4);
	CVPixelBufferUnlockBaseAddress(image, 0);
	VTEncodeInfoFlags info = 0;
	OSStatus status = VTCompressionSessionEncodeFrameWithOutputHandler(encoder->session, image,
		CMTimeMake(encoder->index++, 30), CMTimeMake(1, 30), NULL, &info,
		^(OSStatus error, VTEncodeInfoFlags flags, CMSampleBufferRef sample) {
			done(error || (flags & kVTEncodeInfo_FrameDropped) ? NULL : sample);
		});
	CFRelease(image);
	return !status && !(info & kVTEncodeInfo_FrameDropped);
}

size_t screen_packet(CMSampleBufferRef sample, uint8_t *out, size_t capacity, uint8_t *key) {
	if (!sample || !CMSampleBufferDataIsReady(sample)) return 0;
	CFArrayRef attrs = CMSampleBufferGetSampleAttachmentsArray(sample, false);
	*key = !attrs || !CFArrayGetCount(attrs) ||
		!CFDictionaryContainsKey(CFArrayGetValueAtIndex(attrs, 0), kCMSampleAttachmentKey_NotSync);
	size_t used = 0;
	if (*key) {
		CMFormatDescriptionRef format = CMSampleBufferGetFormatDescription(sample);
		for (int i = 0; i < 2; ++i) {
			const uint8_t *bytes;
			size_t len;
			int header;
			if (!format || CMVideoFormatDescriptionGetH264ParameterSetAtIndex(format,
				i, &bytes, &len, NULL, &header) || header != 4 || len > 65535 || len + 4 > capacity - used)
				return 0;
			uint32_t n = CFSwapInt32HostToBig((uint32_t)len);
			memcpy(out + used, &n, 4);
			memcpy(out + used + 4, bytes, len);
			used += 4 + len;
		}
	}
	CMBlockBufferRef block = CMSampleBufferGetDataBuffer(sample);
	if (!block) return 0;
	size_t len = CMBlockBufferGetDataLength(block);
	if (len && len <= capacity - used && !CMBlockBufferCopyDataBytes(block, 0, len, out + used))
		return used + len;
	return 0;
}

typedef struct {
	VTDecompressionSessionRef session;
	CMVideoFormatDescriptionRef format;
} Decoder;

void screen_decoder_free(Decoder *decoder) {
	if (decoder->session) {
		VTDecompressionSessionInvalidate(decoder->session);
		CFRelease(decoder->session);
	}
	if (decoder->format) CFRelease(decoder->format);
	free(decoder);
}

static void decoded(void *ctx, void *source, OSStatus status, VTDecodeInfoFlags flags,
		CVImageBufferRef image, CMTime pts, CMTime duration) {
	(void)ctx; (void)flags; (void)pts; (void)duration;
	if (!status && image) *(CVPixelBufferRef *)source = (CVPixelBufferRef)CFRetain(image);
}

Decoder *screen_decoder_new(int width, int height, bool surfaces, const uint8_t *sps, size_t a,
		const uint8_t *pps, size_t b) {
	Decoder *decoder = calloc(1, sizeof(Decoder));
	if (!decoder) return NULL;
	const uint8_t *sets[] = { sps, pps };
	size_t lengths[] = { a, b };
	if (CMVideoFormatDescriptionCreateFromH264ParameterSets(NULL, 2, sets, lengths, 4, &decoder->format))
		goto fail;
	CMVideoDimensions dim = CMVideoFormatDescriptionGetDimensions(decoder->format);
	if (dim.width != width || dim.height != height) goto fail;
	int pixel = kCVPixelFormatType_32BGRA;
	CFNumberRef n = CFNumberCreate(NULL, kCFNumberIntType, &pixel);
	CFDictionaryRef empty = CFDictionaryCreate(NULL, NULL, NULL, 0, NULL, NULL);
	const void *keys[] = { kCVPixelBufferPixelFormatTypeKey, kCVPixelBufferIOSurfacePropertiesKey,
		kCVPixelBufferMetalCompatibilityKey };
	const void *values[] = { n, empty, kCFBooleanTrue };
	CFDictionaryRef attrs = CFDictionaryCreate(NULL, keys, values, surfaces ? 3 : 1,
		&kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks);
	CFRelease(empty);
	CFDictionaryRef spec = property(kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder, kCFBooleanTrue);
	VTDecompressionOutputCallbackRecord callback = { decoded, NULL };
	OSStatus status = VTDecompressionSessionCreate(NULL, decoder->format, spec, attrs,
		&callback, &decoder->session);
	if (status && surfaces) {
		// Some decoders can only supply CPU-readable BGRA.
		CFRelease(attrs);
		attrs = property(kCVPixelBufferPixelFormatTypeKey, n);
		status = VTDecompressionSessionCreate(NULL, decoder->format, spec, attrs,
			&callback, &decoder->session);
	}
	CFRelease(n);
	CFRelease(spec);
	CFRelease(attrs);
	if (status) goto fail;
	VTSessionSetProperty(decoder->session, kVTDecompressionPropertyKey_RealTime, kCFBooleanTrue);
	return decoder;
fail:
	screen_decoder_free(decoder);
	return NULL;
}

// No asynchronous or temporal processing flags: the callback completes
// before DecodeFrame returns. The caller owns the returned image.
CVPixelBufferRef screen_decode(Decoder *decoder, const uint8_t *bytes, size_t len) {
	CMBlockBufferRef block = NULL;
	if (CMBlockBufferCreateWithMemoryBlock(NULL, NULL, len, NULL, NULL, 0, len, 0, &block))
		return NULL;
	CMSampleBufferRef sample = NULL;
	OSStatus status = CMBlockBufferReplaceDataBytes(bytes, block, 0, len);
	if (!status) status = CMSampleBufferCreateReady(NULL, block, decoder->format, 1, 0, NULL, 1, &len, &sample);
	CFRelease(block);
	if (status) return NULL;
	CVPixelBufferRef image = NULL;
	status = VTDecompressionSessionDecodeFrame(decoder->session, sample, 0, &image, NULL);
	CFRelease(sample);
	if (status && image) {
		CFRelease(image);
		return NULL;
	}
	return image;
}
