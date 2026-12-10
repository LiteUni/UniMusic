#import "unimusic_app.h"

#import <AppKit/AppKit.h>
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

static CGFloat StatusLyricBaselineFromTop(void) {
  static CGFloat baseline = 13.0;
  static dispatch_once_t once;
  dispatch_once(&once, ^{
    NSLayoutManager *lm = [[NSLayoutManager alloc] init];
    baseline = [lm defaultBaselineOffsetForFont:StatusLyricFont()];
  });
  return baseline;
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

static void DrawTextAtPoint(NSString *text, NSPoint pt, NSColor *color) {
  [text drawAtPoint:pt
      withAttributes:@{
        NSFontAttributeName : StatusLyricFont(),
        NSForegroundColorAttributeName : color
      }];
}

static void DrawLyricLine(NSString *text, CGFloat textWidth, double progress, CGFloat yOffset,
                          CGFloat alpha, CGFloat viewW, CGFloat viewH, CGFloat baseLabelY,
                          CGFloat scale) {
  if (text.length == 0 || textWidth <= 0.0 || alpha <= 0.001) {
    return;
  }
  CGFloat offsetX = 0.0;
  CGFloat splitX = 0.0;
  ComputeLineGeometry(viewW, textWidth, progress, scale, &offsetX, &splitX);

  NSPoint pt = NSMakePoint(offsetX, baseLabelY + yOffset);
  NSColor *litColor = ScaledColor([NSColor labelColor], alpha);
  NSColor *dimColor = ScaledColor([NSColor tertiaryLabelColor], alpha);

  if (progress <= 0.001 || splitX <= offsetX) {
    DrawTextAtPoint(text, pt, dimColor);
    return;
  }
  if (progress >= 0.999 || splitX >= offsetX + textWidth) {
    DrawTextAtPoint(text, pt, litColor);
    return;
  }

  [NSGraphicsContext saveGraphicsState];
  NSRectClip(NSMakeRect(0.0, 0.0, splitX, viewH));
  DrawTextAtPoint(text, pt, litColor);
  [NSGraphicsContext restoreGraphicsState];

  [NSGraphicsContext saveGraphicsState];
  NSRectClip(NSMakeRect(splitX, 0.0, viewW - splitX, viewH));
  DrawTextAtPoint(text, pt, dimColor);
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
@property(nonatomic, assign) double visualProgress;
@property(nonatomic, assign) CGFloat textWidth;
@property(nonatomic, copy) NSString *outgoingText;
@property(nonatomic, assign) CGFloat outgoingTextWidth;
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
  [self.owner onRollTick:timer];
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
  _outgoingText = nil;
}

- (void)viewDidMoveToWindow {
  [super viewDidMoveToWindow];
  if (self.window == nil) {
    [self stopRollTimer];
  }
}

- (void)onRollTick:(NSTimer *)timer {
  (void)timer;
  if (!self.rolling) {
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
  if (viewW <= 1.0 || viewH <= 1.0) {
    return;
  }

  CGFloat scale = BackingScaleForView(self);
  NSFont *font = StatusLyricFont();
  CGFloat targetBaseline = (viewH + font.capHeight) * 0.5;
  CGFloat baseLabelY = round((targetBaseline - StatusLyricBaselineFromTop()) * scale) / scale;

  if (self.rolling && self.outgoingText.length > 0) {
    double rawT = (CACurrentMediaTime() - self.rollStartTime) / kStatusLyricRollDuration;
    if (rawT < 1.0) {
      double eased = LyricRollEase(fmax(rawT, 0.0));
      CGFloat rollOffset = fmin(viewH * 0.45, 9.0);
      DrawLyricLine(self.outgoingText, self.outgoingTextWidth, self.outgoingProgress,
                    -(CGFloat)eased * rollOffset, 1.0 - (CGFloat)eased, viewW, viewH, baseLabelY,
                    scale);
      DrawLyricLine(self.currentText, self.textWidth, self.visualProgress,
                    (1.0 - (CGFloat)eased) * 7.0, (CGFloat)eased, viewW, viewH, baseLabelY, scale);
      return;
    }
  }

  DrawLyricLine(self.currentText, self.textWidth, self.visualProgress, 0.0, 1.0, viewW, viewH,
                baseLabelY, scale);
}

- (void)updateLineIndex:(int32_t)lineIndex text:(NSString *)text progress:(double)progress {
  double clamped = fmin(fmax(progress, 0.0), 1.0);
  NSString *safeText = text != nil ? text : @"";
  BOOL lineChanged =
      (lineIndex != self.currentLineIndex) || ![safeText isEqualToString:self.currentText];

  CGFloat viewW = NSWidth(self.bounds);
  CGFloat viewH = NSHeight(self.bounds);
  CGFloat scale = BackingScaleForView(self);

  if (lineChanged) {
    BOOL canRoll = self.currentText.length > 0 && safeText.length > 0 && self.window != nil &&
                   viewW > 1.0 && viewH > 1.0 && !ReduceMotionEnabled();
    if (canRoll) {
      self.outgoingText = self.currentText;
      self.outgoingTextWidth = self.textWidth;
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
    self.textWidth =
        safeText.length > 0
            ? ceil([safeText sizeWithAttributes:@{NSFontAttributeName : StatusLyricFont()}].width)
            : 0.0;
    ComputeLineGeometry(viewW, self.textWidth, clamped, scale, &_drawnOffsetX, &_drawnSplitX);
    [self setNeedsDisplay:YES];
    return;
  }

  self.visualProgress = clamped;
  if (safeText.length == 0) {
    return;
  }
  CGFloat nextOffsetX = 0.0;
  CGFloat nextSplitX = 0.0;
  ComputeLineGeometry(viewW, self.textWidth, clamped, scale, &nextOffsetX, &nextSplitX);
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
