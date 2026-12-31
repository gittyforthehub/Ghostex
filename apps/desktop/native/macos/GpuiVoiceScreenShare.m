// The screen a user shares with the voice agent during a call (app/voice_agent/screen_share_mac.rs):
// macOS's own sharing picker, then the picked window, app or display as pictures, about two a second
// and only while something on it changes. Pictures only: no sound is ever captured, nothing is
// written to disk, and nothing is captured before the user picked something.
//
// CDXC:VoiceMode 2026-12-30 WHY: SCContentSharingPicker instead of a list of our own. The user's pick in macOS's own picker is the consent, so Ghostex needs no standing Screen Recording permission for it, and macOS shows its own sharing indicator, from which the user can stop it too (`stream:didStopWithError:`).

#import <AppKit/AppKit.h>
#import <CoreMedia/CoreMedia.h>
#import <CoreVideo/CoreVideo.h>
#import <ScreenCaptureKit/ScreenCaptureKit.h>
#include <stdatomic.h>

// Kept in step with `Event` in screen_share_mac.rs.
enum {
  GhostexVoiceScreenShareStarted = 0,
  GhostexVoiceScreenShareCanceled = 1,
  GhostexVoiceScreenShareDenied = 2,
  GhostexVoiceScreenShareFailed = 3,
  GhostexVoiceScreenShareEnded = 4,
};

// Kept in step with `ShareKind` in screen_share_mac.rs.
enum {
  GhostexVoiceScreenShareWindow = 0,
  GhostexVoiceScreenShareApp = 1,
  GhostexVoiceScreenShareDisplay = 2,
};

// The longer side of a picture, enough to read a full display's text.
static const double GhostexVoiceScreenShareLongSide = 1600.0;
static const size_t GhostexVoiceScreenShareThumbnailSide = 192;
static const int32_t GhostexVoiceScreenSharePicturesPerSecond = 2;

typedef void (*GhostexVoiceScreenShareEventFn)(void *context, int32_t event, int32_t kind,
                                               const char *text);
// `x` and `y` are the pointer's place in the picture as shares of its size, negative when it is
// elsewhere. `thumbnail` is `width` * `height` BGRA pixels without padding.
typedef void (*GhostexVoiceScreenShareFrameFn)(void *context, const uint8_t *jpeg, size_t length,
                                               double x, double y, const uint8_t *thumbnail,
                                               uint32_t width, uint32_t height);
typedef void (*GhostexVoiceScreenShareReleaseFn)(void *context);

@interface GhostexVoiceScreenShare
    : NSObject <SCContentSharingPickerObserver, SCStreamOutput, SCStreamDelegate>
@end

@implementation GhostexVoiceScreenShare {
  void *_context;
  GhostexVoiceScreenShareEventFn _event;
  GhostexVoiceScreenShareFrameFn _frame;
  GhostexVoiceScreenShareReleaseFn _release;
  // Everything below is used on this queue only.
  dispatch_queue_t _queue;
  SCStream *_stream;
  SCContentFilter *_filter;
  dispatch_source_t _watch;
  BOOL _started;
  BOOL _over;
  // Set on the main thread at once, so not even a picture already being made goes out after Stop.
  atomic_bool _stopped;
}

- (instancetype)initWithContext:(void *)context
                          event:(GhostexVoiceScreenShareEventFn)event
                          frame:(GhostexVoiceScreenShareFrameFn)frame
                        release:(GhostexVoiceScreenShareReleaseFn)release {
  self = [super init];
  if (self) {
    _context = context;
    _event = event;
    _frame = frame;
    _release = release;
    _queue = dispatch_queue_create("com.ghostex.voice-screen-share", DISPATCH_QUEUE_SERIAL);
    atomic_init(&_stopped, false);
  }
  return self;
}

// The callbacks can't come anymore: the context goes with the object.
- (void)dealloc {
  _release(_context);
}

- (void)showPicker {
  SCContentSharingPicker *picker = SCContentSharingPicker.sharedPicker;
  SCContentSharingPickerConfiguration *configuration =
      [[SCContentSharingPickerConfiguration alloc] init];
  configuration.allowedPickerModes = SCContentSharingPickerModeSingleWindow |
                                     SCContentSharingPickerModeSingleApplication |
                                     SCContentSharingPickerModeSingleDisplay;
  configuration.allowsChangingSelectedContent = NO;
  picker.defaultConfiguration = configuration;
  picker.maximumStreamCount = @1;
  // Adding the same observer again changes nothing.
  [picker addObserver:self];
  picker.active = YES;
  [picker present];
}

// On the main thread: the picker takes no more picks for this share and the capture ends.
- (void)stop {
  atomic_store(&_stopped, true);
  SCContentSharingPicker *picker = SCContentSharingPicker.sharedPicker;
  [picker removeObserver:self];
  picker.active = NO;
  dispatch_async(_queue, ^{
    [self endCapture];
  });
}

#pragma mark - On the queue

- (void)endCapture {
  _over = YES;
  if (_watch) {
    dispatch_source_cancel(_watch);
    _watch = nil;
  }
  SCStream *stream = _stream;
  _stream = nil;
  _filter = nil;
  [stream stopCaptureWithCompletionHandler:^(NSError *error) {
    (void)error;
  }];
}

// The last thing said about this share.
- (void)endWith:(int32_t)event text:(NSString *)text {
  if (_over) {
    return;
  }
  [self endCapture];
  if (!atomic_load(&_stopped)) {
    _event(_context, event, 0, text.UTF8String ?: "");
  }
}

- (void)failWithError:(NSError *)error {
  if ([error.domain isEqualToString:SCStreamErrorDomain] && error.code == SCStreamErrorUserStopped) {
    [self endWith:GhostexVoiceScreenShareEnded text:nil];
  } else if (_started) {
    // The window closed, the display was unplugged, or macOS ended it.
    [self endWith:GhostexVoiceScreenShareEnded text:error.localizedDescription];
  } else if ([error.domain isEqualToString:SCStreamErrorDomain] &&
             error.code == SCStreamErrorUserDeclined) {
    [self endWith:GhostexVoiceScreenShareDenied text:nil];
  } else {
    [self endWith:GhostexVoiceScreenShareFailed text:error.localizedDescription];
  }
}

- (void)startWithFilter:(SCContentFilter *)filter {
  if (_over || _stream) {
    return;
  }
  _filter = filter;
  double scale = filter.pointPixelScale > 0 ? filter.pointPixelScale : 1.0;
  double width = filter.contentRect.size.width * scale;
  double height = filter.contentRect.size.height * scale;
  if (width < 1 || height < 1) {
    width = GhostexVoiceScreenShareLongSide;
    height = GhostexVoiceScreenShareLongSide * 0.625;
  }
  double shrink = MIN(1.0, GhostexVoiceScreenShareLongSide / MAX(width, height));

  SCStreamConfiguration *configuration = [[SCStreamConfiguration alloc] init];
  configuration.width = (size_t)MAX(2.0, round(width * shrink));
  configuration.height = (size_t)MAX(2.0, round(height * shrink));
  configuration.scalesToFit = YES;
  configuration.minimumFrameInterval = CMTimeMake(1, GhostexVoiceScreenSharePicturesPerSecond);
  configuration.queueDepth = 3;
  configuration.pixelFormat = kCVPixelFormatType_32BGRA;
  configuration.colorSpaceName = kCGColorSpaceSRGB;
  configuration.showsCursor = YES;
  configuration.ignoreShadowsSingleWindow = YES;
  configuration.capturesAudio = NO;

  _stream = [[SCStream alloc] initWithFilter:filter configuration:configuration delegate:self];
  NSError *error = nil;
  if (![_stream addStreamOutput:self
                           type:SCStreamOutputTypeScreen
             sampleHandlerQueue:_queue
                          error:&error]) {
    [self failWithError:error];
    return;
  }
  [_stream startCaptureWithCompletionHandler:^(NSError *startError) {
    dispatch_async(self->_queue, ^{
      if (startError) {
        [self failWithError:startError];
      } else {
        [self sayStarted];
      }
    });
  }];
}

// Said once, before the first picture: a still screen may send only one.
- (void)sayStarted {
  if (_started || _over || atomic_load(&_stopped)) {
    return;
  }
  _started = YES;
  int32_t kind = GhostexVoiceScreenShareDisplay;
  if (_filter.style == SCShareableContentStyleWindow) {
    kind = GhostexVoiceScreenShareWindow;
  } else if (_filter.style == SCShareableContentStyleApplication) {
    kind = GhostexVoiceScreenShareApp;
  }
  NSString *name = nil;
  if (@available(macOS 15.2, *)) {
    if (kind == GhostexVoiceScreenShareWindow) {
      name = _filter.includedWindows.firstObject.owningApplication.applicationName;
      [self watchWindow:_filter.includedWindows.firstObject.windowID];
    } else if (kind == GhostexVoiceScreenShareApp) {
      name = _filter.includedApplications.firstObject.applicationName;
    }
  }
  _event(_context, GhostexVoiceScreenShareStarted, kind, name.UTF8String ?: "");
}

// A closed window sends no more pictures and no error, so the share would stay on with nothing in it.
- (void)watchWindow:(CGWindowID)window {
  if (window == kCGNullWindowID) {
    return;
  }
  _watch = dispatch_source_create(DISPATCH_SOURCE_TYPE_TIMER, 0, 0, _queue);
  dispatch_source_set_timer(_watch, dispatch_time(DISPATCH_TIME_NOW, NSEC_PER_SEC), NSEC_PER_SEC,
                            NSEC_PER_SEC / 4);
  __weak GhostexVoiceScreenShare *weakSelf = self;
  dispatch_source_set_event_handler(_watch, ^{
    const void *values[1] = {(const void *)(uintptr_t)window};
    CFArrayRef windows = CFArrayCreate(NULL, values, 1, NULL);
    CFArrayRef found = CGWindowListCreateDescriptionFromArray(windows);
    BOOL closed = found != NULL && CFArrayGetCount(found) == 0;
    if (found) {
      CFRelease(found);
    }
    CFRelease(windows);
    if (closed) {
      [weakSelf endWith:GhostexVoiceScreenShareEnded text:nil];
    }
  });
  dispatch_resume(_watch);
}

// Where the pointer is in the shared content, or (-1, -1).
- (CGPoint)pointerWithFrameInfo:(NSDictionary *)info {
  CGPoint nowhere = CGPointMake(-1, -1);
  CGRect content = _filter.contentRect;
  if (_filter.style == SCShareableContentStyleWindow) {
    // The window may have moved since it was picked.
    CGRect onScreen;
    NSDictionary *rect = info[SCStreamFrameInfoScreenRect];
    if (rect && CGRectMakeWithDictionaryRepresentation((__bridge CFDictionaryRef)rect, &onScreen)) {
      content = onScreen;
    }
  }
  if (content.size.width < 1 || content.size.height < 1) {
    return nowhere;
  }
  CGEventRef event = CGEventCreate(NULL);
  if (!event) {
    return nowhere;
  }
  CGPoint pointer = CGEventGetLocation(event);
  CFRelease(event);
  if (!CGRectContainsPoint(content, pointer)) {
    return nowhere;
  }
  return CGPointMake((pointer.x - content.origin.x) / content.size.width,
                     (pointer.y - content.origin.y) / content.size.height);
}

// The part of the picture that holds the content: a window that changed shape since it was picked
// leaves empty bars beside it.
static CGRect GhostexVoiceScreenShareContentPixels(NSDictionary *info, size_t width, size_t height) {
  CGRect whole = CGRectMake(0, 0, width, height);
  CGRect content;
  NSDictionary *rect = info[SCStreamFrameInfoContentRect];
  double scale = [info[SCStreamFrameInfoScaleFactor] doubleValue];
  if (!rect || scale <= 0 ||
      !CGRectMakeWithDictionaryRepresentation((__bridge CFDictionaryRef)rect, &content)) {
    return whole;
  }
  CGRect pixels = CGRectIntersection(
      whole, CGRectIntegral(CGRectMake(content.origin.x * scale, content.origin.y * scale,
                                       content.size.width * scale, content.size.height * scale)));
  return pixels.size.width < 16 || pixels.size.height < 16 ? whole : pixels;
}

- (void)sendImage:(CGImageRef)image pointer:(CGPoint)pointer {
  NSBitmapImageRep *picture = [[NSBitmapImageRep alloc] initWithCGImage:image];
  NSData *jpeg = [picture representationUsingType:NSBitmapImageFileTypeJPEG
                                       properties:@{NSImageCompressionFactor : @0.7}];
  if (jpeg.length == 0) {
    return;
  }
  size_t width = CGImageGetWidth(image);
  size_t height = CGImageGetHeight(image);
  double shrink = MIN(1.0, (double)GhostexVoiceScreenShareThumbnailSide / MAX(width, height));
  size_t thumbWidth = MAX((size_t)1, (size_t)round(width * shrink));
  size_t thumbHeight = MAX((size_t)1, (size_t)round(height * shrink));
  NSMutableData *thumbnail = [NSMutableData dataWithLength:thumbWidth * thumbHeight * 4];
  CGColorSpaceRef space = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
  CGContextRef small = CGBitmapContextCreate(
      thumbnail.mutableBytes, thumbWidth, thumbHeight, 8, thumbWidth * 4, space,
      (CGBitmapInfo)kCGImageAlphaPremultipliedFirst | kCGBitmapByteOrder32Little);
  CGColorSpaceRelease(space);
  if (!small) {
    return;
  }
  CGContextSetInterpolationQuality(small, kCGInterpolationMedium);
  CGContextDrawImage(small, CGRectMake(0, 0, thumbWidth, thumbHeight), image);
  CGContextRelease(small);
  if (!atomic_load(&_stopped)) {
    _frame(_context, jpeg.bytes, jpeg.length, pointer.x, pointer.y, thumbnail.bytes,
           (uint32_t)thumbWidth, (uint32_t)thumbHeight);
  }
}

#pragma mark - SCStreamOutput, SCStreamDelegate

- (void)stream:(SCStream *)stream
    didOutputSampleBuffer:(CMSampleBufferRef)sampleBuffer
                   ofType:(SCStreamOutputType)type {
  if (type != SCStreamOutputTypeScreen || _over || stream != _stream || atomic_load(&_stopped) ||
      !CMSampleBufferIsValid(sampleBuffer)) {
    return;
  }
  NSArray *attachments =
      (__bridge NSArray *)CMSampleBufferGetSampleAttachmentsArray(sampleBuffer, false);
  NSDictionary *info = attachments.firstObject;
  if ([info[SCStreamFrameInfoStatus] integerValue] != SCFrameStatusComplete) {
    return;
  }
  CVPixelBufferRef pixels = CMSampleBufferGetImageBuffer(sampleBuffer);
  if (!pixels || CVPixelBufferLockBaseAddress(pixels, kCVPixelBufferLock_ReadOnly) != kCVReturnSuccess) {
    return;
  }
  size_t width = CVPixelBufferGetWidth(pixels);
  size_t height = CVPixelBufferGetHeight(pixels);
  CGColorSpaceRef space = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
  CGContextRef context = CGBitmapContextCreate(
      CVPixelBufferGetBaseAddress(pixels), width, height, 8, CVPixelBufferGetBytesPerRow(pixels),
      space, (CGBitmapInfo)kCGImageAlphaNoneSkipFirst | kCGBitmapByteOrder32Little);
  CGColorSpaceRelease(space);
  CGImageRef whole = context ? CGBitmapContextCreateImage(context) : NULL;
  CGContextRelease(context);
  CVPixelBufferUnlockBaseAddress(pixels, kCVPixelBufferLock_ReadOnly);
  if (!whole) {
    return;
  }
  CGImageRef image =
      CGImageCreateWithImageInRect(whole, GhostexVoiceScreenShareContentPixels(info, width, height));
  CGImageRelease(whole);
  if (!image) {
    return;
  }
  [self sayStarted];
  [self sendImage:image pointer:[self pointerWithFrameInfo:info]];
  CGImageRelease(image);
}

- (void)stream:(SCStream *)stream didStopWithError:(NSError *)error {
  dispatch_async(_queue, ^{
    if (stream == self->_stream) {
      [self failWithError:error];
    }
  });
}

#pragma mark - SCContentSharingPickerObserver

- (void)contentSharingPicker:(SCContentSharingPicker *)picker
         didUpdateWithFilter:(SCContentFilter *)filter
                   forStream:(SCStream *)stream {
  if (atomic_load(&_stopped)) {
    return;
  }
  dispatch_async(_queue, ^{
    [self startWithFilter:filter];
  });
}

- (void)contentSharingPicker:(SCContentSharingPicker *)picker didCancelForStream:(SCStream *)stream {
  dispatch_async(_queue, ^{
    if (!self->_stream) {
      [self endWith:GhostexVoiceScreenShareCanceled text:nil];
    }
  });
}

- (void)contentSharingPickerStartDidFailWithError:(NSError *)error {
  dispatch_async(_queue, ^{
    if (!self->_stream) {
      [self failWithError:error];
    }
  });
}

@end

// A share that waits for the user's pick; `context` is released once no callback can come anymore.
// Main thread, like the two below.
void *GhostexVoiceScreenShareCreate(void *context, GhostexVoiceScreenShareEventFn event,
                                    GhostexVoiceScreenShareFrameFn frame,
                                    GhostexVoiceScreenShareReleaseFn release) {
  GhostexVoiceScreenShare *share = [[GhostexVoiceScreenShare alloc] initWithContext:context
                                                                              event:event
                                                                              frame:frame
                                                                            release:release];
  return (__bridge_retained void *)share;
}

void GhostexVoiceScreenShareShowPicker(void *handle) {
  [(__bridge GhostexVoiceScreenShare *)handle showPicker];
}

void GhostexVoiceScreenShareStop(void *handle) {
  GhostexVoiceScreenShare *share = (__bridge_transfer GhostexVoiceScreenShare *)handle;
  [share stop];
}
