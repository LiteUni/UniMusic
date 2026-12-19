#import "motion.h"
#import "sapling_internal.h"
#import "theme.h"

#include <math.h>
#include <stdio.h>

static const NSTimeInterval kScrubberDragEmitInterval = 1.0 / 60.0;

@class SaplingScrubber;

@interface SaplingScrubberTimerTarget : NSObject
@property(nonatomic, weak) SaplingScrubber *owner;
- (void)onFlush:(NSTimer *)timer;
@end

@interface SaplingScrubber : NSView
@property(nonatomic, assign) double fraction;
@property(nonatomic, assign) BOOL hovered;
@property(nonatomic, assign) BOOL dragging;
@property(nonatomic, assign) uint64_t changeHandler;
@property(nonatomic, strong) NSTrackingArea *tracking;
@property(nonatomic, strong) CALayer *grooveLayer;
@property(nonatomic, strong) CALayer *fillLayer;
@property(nonatomic, strong) CALayer *thumbLayer;
@property(nonatomic, assign) NSSize lastLayoutSize;
@property(nonatomic, assign) CGFloat drawnFillWidth;
@property(nonatomic, assign) CGFloat drawnTrackWidth;
@property(nonatomic, assign) BOOL drawnActive;
@property(nonatomic, assign) CFTimeInterval lastEmitTime;
@property(nonatomic, assign) double lastEmittedFraction;
@property(nonatomic, assign) BOOL hasEmittedFraction;
@property(nonatomic, assign) double pendingEmitFraction;
@property(nonatomic, assign) BOOL hasPendingEmit;
@property(nonatomic, strong) NSTimer *emitTimer;
- (void)flushPendingEmit;
@end

@implementation SaplingScrubberTimerTarget
- (void)onFlush:(NSTimer *)timer {
  SaplingScrubber *owner = self.owner;
  if (owner == nil) {
    [timer invalidate];
    return;
  }
  [owner flushPendingEmit];
}
@end

@implementation SaplingScrubber
- (instancetype)initWithFrame:(NSRect)frameRect {
  self = [super initWithFrame:frameRect];
  if (self != nil) {
    _drawnTrackWidth = -1.0;
  }
  return self;
}

- (void)dealloc {
  [self stopEmitTimer];
}

- (void)stopEmitTimer {
  if (_emitTimer != nil) {
    [_emitTimer invalidate];
    _emitTimer = nil;
  }
  _hasPendingEmit = NO;
}

- (NSSize)intrinsicContentSize {
  return NSMakeSize(NSViewNoIntrinsicMetric, 22.0);
}

- (void)ensureLayers {
  self.wantsLayer = YES;
  self.layer.masksToBounds = NO;
  BOOL created = NO;
  if (self.grooveLayer == nil) {
    CALayer *gl = [CALayer layer];
    gl.cornerCurve = kCACornerCurveContinuous;
    [self.layer addSublayer:gl];
    self.grooveLayer = gl;
    created = YES;
  }
  if (self.fillLayer == nil) {
    CALayer *fl = [CALayer layer];
    fl.anchorPoint = CGPointMake(0.0, 0.5);
    fl.cornerCurve = kCACornerCurveContinuous;
    [self.layer addSublayer:fl];
    self.fillLayer = fl;
    created = YES;
  }
  if (self.thumbLayer == nil) {
    CALayer *tl = [CALayer layer];
    tl.bounds = CGRectMake(0.0, 0.0, 10.0, 10.0);
    tl.cornerRadius = 5.0;
    tl.opacity = 0.0F;
    tl.transform = CATransform3DMakeScale(0.5, 0.5, 1.0);
    tl.shadowColor = NSColor.blackColor.CGColor;
    tl.shadowOpacity = 0.22F;
    tl.shadowRadius = 3.0;
    tl.shadowOffset = CGSizeMake(0.0, -1.0);
    [self.layer addSublayer:tl];
    self.thumbLayer = tl;
    created = YES;
  }
  if (created) {
    [self syncColors];
  }
}

- (void)syncColors {
  [self ensureLayers];
  BOOL dark = SPLAppearanceIsDark(self.effectiveAppearance);
  [CATransaction begin];
  [CATransaction setDisableActions:YES];
  self.grooveLayer.backgroundColor =
      (dark ? [NSColor colorWithWhite:1.0 alpha:0.14] : [NSColor colorWithWhite:0.0 alpha:0.12])
          .CGColor;
  self.fillLayer.backgroundColor =
      (dark ? [NSColor colorWithWhite:1.0 alpha:0.88] : [NSColor colorWithWhite:0.0 alpha:0.78])
          .CGColor;
  self.thumbLayer.backgroundColor =
      (dark ? NSColor.whiteColor : [NSColor colorWithWhite:0.15 alpha:1.0]).CGColor;
  [CATransaction commit];
}

- (void)syncStateAnimated:(BOOL)animated isTick:(BOOL)isTick {
  [self ensureLayers];
  CGFloat w = NSWidth(self.bounds);
  CGFloat h = NSHeight(self.bounds);
  if (w <= 0.0 || h <= 0.0) {
    return;
  }

  CGFloat inset = 5.0;
  CGFloat trackW = fmax(1.0, w - (inset * 2.0));
  BOOL active = self.hovered || self.dragging;
  CGFloat trackH = active ? 6.0 : 4.0;
  CGFloat midY = h * 0.5;
  double clamped = SPLClamp(self.fraction, 0.0, 1.0);
  CGFloat scale = (self.window != nil && self.window.backingScaleFactor > 0.0)
                      ? self.window.backingScaleFactor
                      : 2.0;
  CGFloat fillW = round(trackW * (CGFloat)clamped * scale) / scale;

  if ((isTick || !animated) && active == self.drawnActive &&
      fabs(trackW - self.drawnTrackWidth) < 0.01 &&
      fabs(fillW - self.drawnFillWidth) < (0.5 / scale)) {
    return;
  }
  self.drawnFillWidth = fillW;
  self.drawnTrackWidth = trackW;
  self.drawnActive = active;

  CGRect grooveRect = CGRectMake(inset, midY - (trackH * 0.5), trackW, trackH);
  CGRect fillBounds = CGRectMake(0.0, 0.0, fillW, trackH);
  CGPoint fillPos = CGPointMake(inset, midY);
  CGPoint thumbPos = CGPointMake(inset + fillW, midY);

  BOOL vis = animated && SPLViewEffectivelyVisible(self);
  BOOL reduceMotion = SPLReduceMotion();
  if (isTick && vis && !reduceMotion) {
    CALayer *fPres =
        self.fillLayer.presentationLayer != nil ? self.fillLayer.presentationLayer : self.fillLayer;
    CALayer *tPres = self.thumbLayer.presentationLayer != nil ? self.thumbLayer.presentationLayer
                                                              : self.thumbLayer;
    [self.fillLayer removeAnimationForKey:@"scrubFillTick"];
    [self.thumbLayer removeAnimationForKey:@"scrubThumbTick"];
    CABasicAnimation *fb = [CABasicAnimation animationWithKeyPath:@"bounds"];
    fb.fromValue = [NSValue valueWithRect:NSRectFromCGRect(fPres.bounds)];
    fb.toValue = [NSValue valueWithRect:NSRectFromCGRect(fillBounds)];
    fb.duration = 0.105;
    fb.timingFunction = [CAMediaTimingFunction functionWithName:kCAMediaTimingFunctionLinear];
    [self.fillLayer addAnimation:fb forKey:@"scrubFillTick"];

    CABasicAnimation *tp = [CABasicAnimation animationWithKeyPath:@"position"];
    tp.fromValue = [NSValue valueWithPoint:NSPointFromCGPoint(tPres.position)];
    tp.toValue = [NSValue valueWithPoint:NSPointFromCGPoint(thumbPos)];
    tp.duration = 0.105;
    tp.timingFunction = [CAMediaTimingFunction functionWithName:kCAMediaTimingFunctionLinear];
    [self.thumbLayer addAnimation:tp forKey:@"scrubThumbTick"];

    [CATransaction begin];
    [CATransaction setDisableActions:YES];
    self.fillLayer.bounds = fillBounds;
    self.fillLayer.position = fillPos;
    self.thumbLayer.position = thumbPos;
    [CATransaction commit];
    return;
  }

  [self.fillLayer removeAnimationForKey:@"scrubFillTick"];
  [self.thumbLayer removeAnimationForKey:@"scrubThumbTick"];

  if (vis && !isTick) {
    NSTimeInterval dur = active ? kSaplingMotionFast : kSaplingMotionFastExit;
    SPLAnimateLayerFrame(self.grooveLayer, grooveRect, dur, 0.0, !active, @"scrubGroove");
    SPLAnimateLayerFrame(self.fillLayer, CGRectMake(inset, midY - (trackH * 0.5), fillW, trackH),
                         dur, 0.0, !active, @"scrubFill");
    [CATransaction begin];
    [CATransaction setDisableActions:YES];
    self.grooveLayer.cornerRadius = trackH * 0.5;
    self.fillLayer.cornerRadius = trackH * 0.5;
    self.thumbLayer.position = thumbPos;
    [CATransaction commit];
    SPLAnimateLayerOpacity(self.thumbLayer, active ? 1.0F : 0.0F, dur, !active, @"scrubThumbOp");
    CATransform3D tScale = CATransform3DMakeScale(0.5, 0.5, 1.0);
    if (self.dragging) {
      tScale = CATransform3DMakeScale(1.18, 1.18, 1.0);
    } else if (active) {
      tScale = CATransform3DIdentity;
    }
    NSTimeInterval tDur = active ? kSaplingMotionPressRelease : kSaplingMotionFastExit;
    if (self.dragging) {
      tDur = kSaplingMotionFast;
    }
    SPLAnimateLayerTransform(self.thumbLayer, tScale, tDur, 0.0, !active, @"scrubThumbScale");
  } else {
    [CATransaction begin];
    [CATransaction setDisableActions:YES];
    self.grooveLayer.frame = grooveRect;
    self.grooveLayer.cornerRadius = trackH * 0.5;
    self.fillLayer.position = fillPos;
    self.fillLayer.bounds = fillBounds;
    self.fillLayer.cornerRadius = trackH * 0.5;
    self.thumbLayer.position = thumbPos;
    self.thumbLayer.opacity = active ? 1.0F : 0.0F;
    CATransform3D tScale = CATransform3DMakeScale(0.5, 0.5, 1.0);
    if (self.dragging) {
      tScale = CATransform3DMakeScale(1.18, 1.18, 1.0);
    } else if (active) {
      tScale = CATransform3DIdentity;
    }
    self.thumbLayer.transform = tScale;
    [CATransaction commit];
  }
}

- (void)layout {
  [super layout];
  if (!NSEqualSizes(self.bounds.size, self.lastLayoutSize)) {
    self.lastLayoutSize = self.bounds.size;
    [self syncStateAnimated:NO isTick:NO];
  }
}

- (void)viewDidMoveToWindow {
  [super viewDidMoveToWindow];
  if (self.window == nil) {
    [self stopEmitTimer];
  }
  [self syncColors];
  [self syncStateAnimated:NO isTick:NO];
}

- (void)viewDidChangeEffectiveAppearance {
  [super viewDidChangeEffectiveAppearance];
  [self syncColors];
}

- (void)updateTrackingAreas {
  [super updateTrackingAreas];
  if (self.tracking != nil) {
    return;
  }
  self.tracking =
      [[NSTrackingArea alloc] initWithRect:NSZeroRect
                                   options:NSTrackingMouseEnteredAndExited |
                                           NSTrackingActiveAlways | NSTrackingInVisibleRect
                                     owner:self
                                  userInfo:nil];
  [self addTrackingArea:self.tracking];
}

- (void)mouseEntered:(NSEvent *)event {
  (void)event;
  self.hovered = YES;
  [self syncStateAnimated:YES isTick:NO];
}

- (void)mouseExited:(NSEvent *)event {
  (void)event;
  self.hovered = NO;
  [self syncStateAnimated:YES isTick:NO];
}

- (double)fractionForEvent:(NSEvent *)event {
  NSPoint pt = [self convertPoint:event.locationInWindow fromView:nil];
  CGFloat inset = 5.0;
  CGFloat trackW = fmax(1.0, NSWidth(self.bounds) - (inset * 2.0));
  double raw = (pt.x - inset) / trackW;
  return SPLClamp(raw, 0.0, 1.0);
}

- (void)emitFractionImmediate:(double)frac {
  self.hasPendingEmit = NO;
  self.lastEmittedFraction = frac;
  self.hasEmittedFraction = YES;
  self.lastEmitTime = CACurrentMediaTime();
  if (self.changeHandler != 0) {
    char buf[32];
    snprintf(buf, sizeof(buf), "%.6f", frac);
    SPLPostEvent(self.changeHandler, buf);
  }
}

- (void)flushPendingEmit {
  if (_emitTimer != nil) {
    [_emitTimer invalidate];
    _emitTimer = nil;
  }
  if (!self.hasPendingEmit) {
    return;
  }
  double frac = self.pendingEmitFraction;
  if (!self.hasEmittedFraction || fabs(frac - self.lastEmittedFraction) >= 1e-4) {
    [self emitFractionImmediate:frac];
  } else {
    self.hasPendingEmit = NO;
  }
}

- (void)mouseDown:(NSEvent *)event {
  self.dragging = YES;
  [self stopEmitTimer];
  double frac = [self fractionForEvent:event];
  self.fraction = frac;
  [self syncStateAnimated:NO isTick:NO];
  [self emitFractionImmediate:frac];
  [self syncStateAnimated:YES isTick:NO];
}

- (void)mouseDragged:(NSEvent *)event {
  if (!self.dragging) {
    return;
  }
  double frac = [self fractionForEvent:event];
  self.fraction = frac;
  [self syncStateAnimated:NO isTick:NO];
  if (self.hasEmittedFraction && fabs(frac - self.lastEmittedFraction) < 1e-4 &&
      !self.hasPendingEmit) {
    return;
  }
  CFTimeInterval elapsed = CACurrentMediaTime() - self.lastEmitTime;
  if (elapsed >= kScrubberDragEmitInterval) {
    [self stopEmitTimer];
    [self emitFractionImmediate:frac];
    return;
  }
  self.pendingEmitFraction = frac;
  self.hasPendingEmit = YES;
  if (self.emitTimer == nil) {
    SaplingScrubberTimerTarget *target = [[SaplingScrubberTimerTarget alloc] init];
    target.owner = self;
    NSTimer *timer = [NSTimer timerWithTimeInterval:(kScrubberDragEmitInterval - elapsed)
                                             target:target
                                           selector:@selector(onFlush:)
                                           userInfo:nil
                                            repeats:NO];
    [[NSRunLoop mainRunLoop] addTimer:timer forMode:NSRunLoopCommonModes];
    self.emitTimer = timer;
  }
}

- (void)mouseUp:(NSEvent *)event {
  if (self.dragging) {
    double frac = [self fractionForEvent:event];
    self.dragging = NO;
    [self stopEmitTimer];
    self.fraction = frac;
    [self syncStateAnimated:NO isTick:NO];
    if (!self.hasEmittedFraction || fabs(frac - self.lastEmittedFraction) >= 1e-6) {
      [self emitFractionImmediate:frac];
    }
    [self syncStateAnimated:YES isTick:NO];
  }
}
@end

int64_t SPLScrubberCreate(uint64_t changeHandler) {
  SaplingScrubber *scrubber = [[SaplingScrubber alloc] init];
  scrubber.translatesAutoresizingMaskIntoConstraints = NO;
  scrubber.changeHandler = changeHandler;
  SPLSetViewInteractiveSurface(scrubber, YES);
  [scrubber setContentHuggingPriority:1 forOrientation:NSLayoutConstraintOrientationHorizontal];
  [scrubber setContentCompressionResistancePriority:NSLayoutPriorityDefaultLow
                                     forOrientation:NSLayoutConstraintOrientationHorizontal];
  [scrubber.heightAnchor constraintEqualToConstant:22.0].active = YES;
  [scrubber ensureLayers];
  return SPLPutHandle(scrubber);
}

void SPLScrubberSetProgress(int64_t handle, double fraction) {
  id obj = SPLGetHandle(handle);
  if (![obj isKindOfClass:[SaplingScrubber class]]) {
    return;
  }
  SaplingScrubber *scrubber = (SaplingScrubber *)obj;
  if (!scrubber.dragging) {
    double clamped = SPLClamp(fraction, 0.0, 1.0);
    double delta = clamped - scrubber.fraction;
    BOOL smoothTick = (delta > 0.0 && delta < 0.035 && SPLViewEffectivelyVisible(scrubber));
    scrubber.fraction = clamped;
    [scrubber syncStateAnimated:smoothTick isTick:smoothTick];
  }
}
