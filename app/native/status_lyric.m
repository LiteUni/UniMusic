#import "unimusic_app.h"

#import <AppKit/AppKit.h>
#import <CoreText/CoreText.h>
#import <QuartzCore/QuartzCore.h>
#include <math.h>

#import "sapling_bridge.h"

static const CGFloat kStatusLyricPadX = 8.0;
static const NSTimeInterval kStatusLyricRollDuration = 0.24;

static BOOL ReduceMotionEnabled(void) {
  return [[NSWorkspace sharedWorkspace] accessibilityDisplayShouldReduceMotion];
}

static NSFont *StatusLyricFont(void) {
  static NSFont *font = nil;
  static dispatch_once_t once;
  dispatch_once(&once, ^{
    font = [NSFont systemFontOfSize:13.0 weight:NSFontWeightMedium];
  });
  return font;
}

@interface UniCachedLyricLine : NSObject
@property(nonatomic, strong) id ctLineObj;
@property(nonatomic, assign) CGFloat width;
@end

@implementation UniCachedLyricLine
@end

static NSCache<NSString *, UniCachedLyricLine *> *StatusLyricLineCache(void) {
  static NSCache<NSString *, UniCachedLyricLine *> *cache = nil;
  static dispatch_once_t once;
  dispatch_once(&once, ^{
    cache = [[NSCache alloc] init];
    cache.countLimit = 64;
  });
  return cache;
}

static UniCachedLyricLine *BuildOrFetchCachedLine(NSString *text) {
  if (text.length == 0) {
    return nil;
  }
  NSCache<NSString *, UniCachedLyricLine *> *cache = StatusLyricLineCache();
  UniCachedLyricLine *cached = [cache objectForKey:text];
  if (cached != nil) {
    return cached;
  }
  static NSDictionary *attrs = nil;
  static dispatch_once_t once;
  dispatch_once(&once, ^{
    attrs = @{
      NSFontAttributeName : StatusLyricFont(),
      (id)kCTForegroundColorFromContextAttributeName : @YES,
    };
  });
  NSAttributedString *attrStr = [[NSAttributedString alloc] initWithString:text attributes:attrs];
  CTLineRef line = CTLineCreateWithAttributedString((__bridge CFAttributedStringRef)attrStr);
  if (line == NULL) {
    return nil;
  }
  CGFloat width = ceil(CTLineGetTypographicBounds(line, NULL, NULL, NULL));
  UniCachedLyricLine *entry = [[UniCachedLyricLine alloc] init];
  entry.ctLineObj = CFBridgingRelease(line);
  entry.width = width;
  [cache setObject:entry forKey:text];
  return entry;
}

static double LyricRollEase(double t) {
  if (t <= 0.0) {
    return 0.0;
  }
  if (t >= 1.0) {
    return 1.0;
  }
  double lo = 0.0;
  double hi = 1.0;
  for (int i = 0; i < 10; i++) {
    double u = (lo + hi) * 0.5;
    double inv = 1.0 - u;
    double x = (3.0 * inv * inv * u * 0.22) + (3.0 * inv * u * u * 0.36) + (u * u * u);
    if (x < t) {
      lo = u;
    } else {
      hi = u;
    }
  }
  double u = (lo + hi) * 0.5;
  double inv = 1.0 - u;
  return 1.0 - (inv * inv * inv);
}

static CGFloat BackingScaleForView(NSView *view) {
  return (view.window != nil && view.window.backingScaleFactor > 0.0)
             ? view.window.backingScaleFactor
             : 2.0;
}

static void ComputeLineGeometry(CGFloat viewW, CGFloat textWidth, double progress, CGFloat scale,
                                CGFloat *outOffsetX, CGFloat *outSplitX) {
  CGFloat availW = viewW - (kStatusLyricPadX * 2.0);
  CGFloat overflow = textWidth - availW;
  CGFloat offsetX = kStatusLyricPadX;
  if (overflow > 1.0) {
    double panFrac = fmin(fmax((progress - 0.14) / 0.72, 0.0), 1.0);
    offsetX = round((kStatusLyricPadX - ((CGFloat)panFrac * overflow)) * scale) / scale;
  } else {
    offsetX = fmax(kStatusLyricPadX, round(((viewW - textWidth) * 0.5) * scale) / scale);
  }
  CGFloat clipW = fmin(fmax(round(textWidth * (CGFloat)progress * scale) / scale, 0.0), textWidth);
  *outOffsetX = offsetX;
  *outSplitX = fmin(fmax(offsetX + clipW, 0.0), viewW);
}

static NSColor *ScaledColor(NSColor *base, CGFloat alpha) {
  if (alpha >= 0.999) {
    return base;
  }
  return [base colorWithAlphaComponent:(base.alphaComponent * alpha)];
}

static void DrawCTLineAt(CGContextRef ctx, CTLineRef line, CGFloat x, CGFloat baselineY,
                         NSColor *color) {
  [color setFill];
  CGContextSetTextMatrix(ctx, CGAffineTransformMakeScale(1.0, -1.0));
  CGContextSetTextPosition(ctx, x, baselineY);
  CTLineDraw(line, ctx);
}

static void DrawLyricLine(CGContextRef ctx, UniCachedLyricLine *cachedLine, double progress,
                          CGFloat yOffset, CGFloat alpha, CGFloat viewW, CGFloat viewH,
                          CGFloat targetBaseline, CGFloat scale) {
  CTLineRef ctLine = cachedLine != nil ? (__bridge CTLineRef)cachedLine.ctLineObj : NULL;
  if (ctx == NULL || ctLine == NULL || cachedLine.width <= 0.0 || alpha <= 0.001) {
    return;
  }
  CGFloat textWidth = cachedLine.width;
  CGFloat offsetX = 0.0;
  CGFloat splitX = 0.0;
  ComputeLineGeometry(viewW, textWidth, progress, scale, &offsetX, &splitX);

  CGFloat baselineY = round((targetBaseline + yOffset) * scale) / scale;
  NSColor *litColor = ScaledColor([NSColor labelColor], alpha);
  NSColor *dimColor = ScaledColor([NSColor tertiaryLabelColor], alpha);

  if (progress <= 0.001 || splitX <= offsetX) {
    DrawCTLineAt(ctx, ctLine, offsetX, baselineY, dimColor);
    return;
  }
  if (progress >= 0.999 || splitX >= offsetX + textWidth) {
    DrawCTLineAt(ctx, ctLine, offsetX, baselineY, litColor);
    return;
  }

  [NSGraphicsContext saveGraphicsState];
  NSRectClip(NSMakeRect(0.0, 0.0, splitX, viewH));
  DrawCTLineAt(ctx, ctLine, offsetX, baselineY, litColor);
  [NSGraphicsContext restoreGraphicsState];

  [NSGraphicsContext saveGraphicsState];
  NSRectClip(NSMakeRect(splitX, 0.0, viewW - splitX, viewH));
  DrawCTLineAt(ctx, ctLine, offsetX, baselineY, dimColor);
  [NSGraphicsContext restoreGraphicsState];
}

@class UniStatusLyricView;

@interface UniStatusLyricTimerTarget : NSObject
@property(nonatomic, weak) UniStatusLyricView *owner;
- (void)onTick:(NSTimer *)timer;
@end

@interface UniStatusLyricView : NSView
@property(nonatomic, assign) int32_t currentLineIndex;
@property(nonatomic, copy) NSString *currentText;
@property(nonatomic, strong) UniCachedLyricLine *currentLine;
@property(nonatomic, assign) double visualProgress;
@property(nonatomic, strong) UniCachedLyricLine *outgoingLine;
@property(nonatomic, assign) double outgoingProgress;
@property(nonatomic, assign) CFTimeInterval rollStartTime;
@property(nonatomic, assign) BOOL rolling;
@property(nonatomic, strong) NSTimer *rollTimer;
@property(nonatomic, assign) CGFloat drawnOffsetX;
@property(nonatomic, assign) CGFloat drawnSplitX;
- (void)onRollTick:(NSTimer *)timer;
@end

@implementation UniStatusLyricTimerTarget
- (void)onTick:(NSTimer *)timer {
  UniStatusLyricView *owner = self.owner;
  if (owner == nil) {
    [timer invalidate];
    return;
  }
  [owner onRollTick:timer];
}
@end

@implementation UniStatusLyricView

- (instancetype)initWithFrame:(NSRect)frameRect {
  self = [super initWithFrame:frameRect];
  if (self != nil) {
    self.postsFrameChangedNotifications = NO;
    self.postsBoundsChangedNotifications = NO;
    _currentLineIndex = -1;
    _currentText = @"";
    _drawnOffsetX = NAN;
    _drawnSplitX = NAN;
  }
  return self;
}

- (void)dealloc {
  [self stopRollTimer];
}

- (BOOL)isFlipped {
  return YES;
}

- (NSView *)hitTest:(NSPoint)point {
  (void)point;
  return nil;
}

- (void)stopRollTimer {
  if (_rollTimer != nil) {
    [_rollTimer invalidate];
    _rollTimer = nil;
  }
  _rolling = NO;
  _outgoingLine = nil;
}

- (void)viewDidMoveToWindow {
  [super viewDidMoveToWindow];
  if (self.window == nil) {
    [self stopRollTimer];
    _drawnOffsetX = NAN;
    _drawnSplitX = NAN;
  }
}

- (void)viewDidHide {
  [super viewDidHide];
  [self stopRollTimer];
  _drawnOffsetX = NAN;
  _drawnSplitX = NAN;
}

- (void)onRollTick:(NSTimer *)timer {
  (void)timer;
  if (!self.rolling || self.window == nil || self.hiddenOrHasHiddenAncestor) {
    [self stopRollTimer];
    return;
  }
  if ((CACurrentMediaTime() - self.rollStartTime) >= kStatusLyricRollDuration) {
    [self stopRollTimer];
  }
  [self setNeedsDisplay:YES];
}

- (void)drawRect:(NSRect)dirtyRect {
  (void)dirtyRect;
  CGFloat viewW = NSWidth(self.bounds);
  CGFloat viewH = NSHeight(self.bounds);
  if (viewW <= 1.0 || viewH <= 1.0 || self.currentLine == nil) {
    return;
  }
  CGContextRef ctx = [NSGraphicsContext currentContext].CGContext;
  if (ctx == NULL) {
    return;
  }

  CGFloat scale = BackingScaleForView(self);
  CGFloat targetBaseline = (viewH + StatusLyricFont().capHeight) * 0.5;

  if (self.rolling && self.outgoingLine != nil) {
    double rawT = (CACurrentMediaTime() - self.rollStartTime) / kStatusLyricRollDuration;
    if (rawT < 1.0) {
      double eased = LyricRollEase(fmax(rawT, 0.0));
      CGFloat rollOffset = fmin(viewH * 0.45, 9.0);
      DrawLyricLine(ctx, self.outgoingLine, self.outgoingProgress, -(CGFloat)eased * rollOffset,
                    1.0 - (CGFloat)eased, viewW, viewH, targetBaseline, scale);
      DrawLyricLine(ctx, self.currentLine, self.visualProgress, (1.0 - (CGFloat)eased) * 7.0,
                    (CGFloat)eased, viewW, viewH, targetBaseline, scale);
      return;
    }
  }

  DrawLyricLine(ctx, self.currentLine, self.visualProgress, 0.0, 1.0, viewW, viewH, targetBaseline,
                scale);
}

- (void)updateLineIndex:(int32_t)lineIndex text:(NSString *)text progress:(double)progress {
  double clamped = isfinite(progress) ? fmin(fmax(progress, 0.0), 1.0) : 0.0;
  NSString *safeText = text != nil ? text : @"";
  BOOL lineChanged =
      (lineIndex != self.currentLineIndex) || ![safeText isEqualToString:self.currentText];

  CGFloat viewW = NSWidth(self.bounds);
  CGFloat viewH = NSHeight(self.bounds);
  CGFloat scale = BackingScaleForView(self);
  BOOL viewActive = (self.window != nil && !self.hiddenOrHasHiddenAncestor);

  if (lineChanged) {
    BOOL canRoll = self.currentLine != nil && safeText.length > 0 && viewActive && viewW > 1.0 &&
                   viewH > 1.0 && !ReduceMotionEnabled();
    if (canRoll) {
      self.outgoingLine = self.currentLine;
      self.outgoingProgress = self.visualProgress;
      self.rollStartTime = CACurrentMediaTime();
      self.rolling = YES;
      if (self.rollTimer == nil) {
        UniStatusLyricTimerTarget *target = [[UniStatusLyricTimerTarget alloc] init];
        target.owner = self;
        NSTimer *timer = [NSTimer timerWithTimeInterval:(1.0 / 60.0)
                                                 target:target
                                               selector:@selector(onTick:)
                                               userInfo:nil
                                                repeats:YES];
        [[NSRunLoop mainRunLoop] addTimer:timer forMode:NSRunLoopCommonModes];
        self.rollTimer = timer;
      }
    } else {
      [self stopRollTimer];
    }

    self.currentLineIndex = lineIndex;
    self.currentText = safeText;
    self.visualProgress = clamped;
    self.currentLine = BuildOrFetchCachedLine(safeText);
    if (viewActive) {
      CGFloat textW = self.currentLine != nil ? self.currentLine.width : 0.0;
      ComputeLineGeometry(viewW, textW, clamped, scale, &_drawnOffsetX, &_drawnSplitX);
      [self setNeedsDisplay:YES];
    } else {
      self.drawnOffsetX = NAN;
      self.drawnSplitX = NAN;
    }
    return;
  }

  self.visualProgress = clamped;
  if (self.currentLine == nil || !viewActive) {
    return;
  }
  CGFloat nextOffsetX = 0.0;
  CGFloat nextSplitX = 0.0;
  ComputeLineGeometry(viewW, self.currentLine.width, clamped, scale, &nextOffsetX, &nextSplitX);
  CGFloat threshold = 0.5 / scale;
  if (!self.rolling && fabs(nextOffsetX - self.drawnOffsetX) < threshold &&
      fabs(nextSplitX - self.drawnSplitX) < threshold) {
    return;
  }
  self.drawnOffsetX = nextOffsetX;
  self.drawnSplitX = nextSplitX;
  [self setNeedsDisplay:YES];
}

@end

int64_t UNIStatusLyricViewCreate(void) {
  UniStatusLyricView *view =
      [[UniStatusLyricView alloc] initWithFrame:NSMakeRect(0.0, 0.0, 204.0, 22.0)];
  return SPLRegisterView(view);
}

void UNIStatusLyricViewUpdate(int64_t handle, int32_t lineIndex, const char *text,
                              double progress) {
  NSView *view = SPLResolveView(handle);
  if (![view isKindOfClass:[UniStatusLyricView class]]) {
    return;
  }
  NSString *nsText = text != nil ? [NSString stringWithUTF8String:text] : @"";
  [(UniStatusLyricView *)view updateLineIndex:lineIndex
                                         text:(nsText != nil ? nsText : @"")
                                     progress:progress];
}
