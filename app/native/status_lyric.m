#import "unimusic_app.h"

#import <AppKit/AppKit.h>
#import <QuartzCore/QuartzCore.h>
#include <math.h>

#import "sapling_bridge.h"

static const CGFloat kStatusLyricPadX = 8.0;
static const NSTimeInterval kStatusLyricRollDuration = 0.24;
static const NSTimeInterval kStatusLyricTickDuration = 0.11;

@interface UniFlippedStatusView : NSView
@end

@implementation UniFlippedStatusView
- (BOOL)isFlipped {
  return YES;
}

- (NSView *)hitTest:(NSPoint)point {
  (void)point;
  return nil;
}
@end

static NSTextField *MakeStatusLyricLabel(NSColor *color) {
  NSTextField *label = [NSTextField labelWithString:@""];
  label.font = [NSFont systemFontOfSize:13.0 weight:NSFontWeightMedium];
  label.textColor = color;
  label.lineBreakMode = NSLineBreakByClipping;
  label.maximumNumberOfLines = 1;
  label.usesSingleLineMode = YES;
  label.alignment = NSTextAlignmentLeft;
  label.wantsLayer = YES;
  label.translatesAutoresizingMaskIntoConstraints = YES;
  return label;
}

static BOOL ReduceMotionEnabled(void) {
  return [[NSWorkspace sharedWorkspace] accessibilityDisplayShouldReduceMotion];
}

static CAMediaTimingFunction *LyricEaseCurve(void) {
  return [CAMediaTimingFunction functionWithControlPoints:0.22F:1.0F:0.36F:1.0F];
}

static void AnimateRollTransform(CALayer *layer, CGFloat fromY, CGFloat toY, NSString *key) {
  CABasicAnimation *anim = [CABasicAnimation animationWithKeyPath:@"transform"];
  anim.fromValue = [NSValue valueWithCATransform3D:CATransform3DMakeTranslation(0.0, fromY, 0.0)];
  anim.toValue = [NSValue valueWithCATransform3D:CATransform3DMakeTranslation(0.0, toY, 0.0)];
  anim.duration = kStatusLyricRollDuration;
  anim.timingFunction = LyricEaseCurve();
  [layer addAnimation:anim forKey:key];
  layer.transform =
      toY == 0.0 ? CATransform3DIdentity : CATransform3DMakeTranslation(0.0, toY, 0.0);
}

static void AddLinearTickAnimation(CALayer *layer, NSString *keyPath, id fromValue, id toValue,
                                   NSString *key) {
  CABasicAnimation *anim = [CABasicAnimation animationWithKeyPath:keyPath];
  anim.fromValue = fromValue;
  anim.toValue = toValue;
  anim.duration = kStatusLyricTickDuration;
  anim.timingFunction = [CAMediaTimingFunction functionWithName:kCAMediaTimingFunctionLinear];
  [layer addAnimation:anim forKey:key];
}

static void AnimateLinearPosition(CALayer *layer, CGPoint fromPos, CGPoint toPos, NSString *key) {
  [layer removeAnimationForKey:key];
  if (fabs(fromPos.x - toPos.x) <= 0.01 && fabs(fromPos.y - toPos.y) <= 0.01) {
    return;
  }
  AddLinearTickAnimation(layer, @"position", [NSValue valueWithPoint:NSPointFromCGPoint(fromPos)],
                         [NSValue valueWithPoint:NSPointFromCGPoint(toPos)], key);
}

static void AnimateLinearBounds(CALayer *layer, CGRect fromBounds, CGRect toBounds, NSString *key) {
  [layer removeAnimationForKey:key];
  if (fabs(CGRectGetWidth(fromBounds) - CGRectGetWidth(toBounds)) <= 0.01 &&
      fabs(CGRectGetHeight(fromBounds) - CGRectGetHeight(toBounds)) <= 0.01) {
    return;
  }
  AddLinearTickAnimation(layer, @"bounds", [NSValue valueWithRect:NSRectFromCGRect(fromBounds)],
                         [NSValue valueWithRect:NSRectFromCGRect(toBounds)], key);
}

@interface UniStatusLyricView : NSView
@property(nonatomic, strong) UniFlippedStatusView *contentLayerHost;
// Shared panning host keeps dimLabel and litClipView locked horizontally
@property(nonatomic, strong) UniFlippedStatusView *lineHost;
@property(nonatomic, strong) NSTextField *dimLabel;
@property(nonatomic, strong) NSView *litClipView;
@property(nonatomic, strong) NSTextField *litLabel;
@property(nonatomic, weak) NSImageView *ghostView;
@property(nonatomic, assign) int32_t currentLineIndex;
@property(nonatomic, copy) NSString *currentText;
@property(nonatomic, assign) double targetProgress;
@property(nonatomic, assign) double visualProgress;
@property(nonatomic, assign) CGFloat textWidth;
@end

@implementation UniStatusLyricView

- (instancetype)initWithFrame:(NSRect)frameRect {
  self = [super initWithFrame:frameRect];
  if (self != nil) {
    self.wantsLayer = YES;
    self.layer.masksToBounds = YES;
    _currentLineIndex = -1;
    _currentText = @"";
    _contentLayerHost = [[UniFlippedStatusView alloc] initWithFrame:self.bounds];
    _contentLayerHost.wantsLayer = YES;
    _contentLayerHost.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    [self addSubview:_contentLayerHost];

    _dimLabel = MakeStatusLyricLabel([NSColor tertiaryLabelColor]);
    _lineHost = [[UniFlippedStatusView alloc] initWithFrame:NSZeroRect];
    _lineHost.wantsLayer = YES;
    _litClipView = [[UniFlippedStatusView alloc] initWithFrame:NSZeroRect];
    _litClipView.wantsLayer = YES;
    _litClipView.layer.masksToBounds = YES;
    _litLabel = MakeStatusLyricLabel([NSColor labelColor]);

    [_contentLayerHost addSubview:_lineHost];
    [_lineHost addSubview:_dimLabel];
    [_lineHost addSubview:_litClipView];
    [_litClipView addSubview:_litLabel];
  }
  return self;
}

- (BOOL)isFlipped {
  return YES;
}

- (NSView *)hitTest:(NSPoint)point {
  (void)point;
  return nil;
}

- (void)layout {
  [super layout];
  self.contentLayerHost.frame = self.bounds;
  [self applyFramesAnimated:NO];
}

- (void)viewDidChangeEffectiveAppearance {
  [super viewDidChangeEffectiveAppearance];
  self.dimLabel.textColor = [NSColor tertiaryLabelColor];
  self.litLabel.textColor = [NSColor labelColor];
}

- (void)applyFramesAnimated:(BOOL)animated {
  CGFloat viewW = NSWidth(self.bounds);
  CGFloat viewH = NSHeight(self.bounds);
  if (viewW <= 1.0 || viewH <= 1.0) {
    return;
  }

  CGFloat availW = viewW - (kStatusLyricPadX * 2.0);
  CGFloat labelW = self.textWidth;
  NSFont *font = self.dimLabel.font;
  CGFloat baselineFromTop = self.dimLabel.firstBaselineOffsetFromTop;
  CGFloat labelH =
      ceil(fmax(font.ascender - font.descender + 2.0, baselineFromTop - font.descender));
  CGFloat scale = (self.window != nil && self.window.backingScaleFactor > 0.0)
                      ? self.window.backingScaleFactor
                      : 2.0;
  CGFloat targetBaseline = (viewH + font.capHeight) * 0.5;
  CGFloat labelY = round((targetBaseline - baselineFromTop) * scale) / scale;

  CGFloat overflow = labelW - availW;
  CGFloat offsetX = kStatusLyricPadX;
  if (overflow > 1.0) {
    double panFrac = (self.visualProgress - 0.14) / 0.72;
    if (panFrac < 0.0) {
      panFrac = 0.0;
    } else if (panFrac > 1.0) {
      panFrac = 1.0;
    }
    offsetX = round((kStatusLyricPadX - ((CGFloat)panFrac * overflow)) * scale) / scale;
  } else {
    offsetX = round(((viewW - labelW) * 0.5) * scale) / scale;
    if (offsetX < kStatusLyricPadX) {
      offsetX = kStatusLyricPadX;
    }
  }

  CGFloat lineW = fmax(labelW, 1.0);
  CGRect lineRect = NSMakeRect(offsetX, labelY, lineW, labelH);
  CGRect localLabelRect = NSMakeRect(0.0, 0.0, lineW, labelH);
  CGFloat clipW = round(labelW * (CGFloat)self.visualProgress * scale) / scale;
  if (clipW < 0.0) {
    clipW = 0.0;
  } else if (clipW > labelW) {
    clipW = labelW;
  }
  CGRect clipRect = NSMakeRect(0.0, 0.0, clipW, labelH);

  BOOL shouldAnimate = animated && !ReduceMotionEnabled();
  CGPoint fromLinePos = CGPointZero;
  CGPoint fromClipPos = CGPointZero;
  CGRect fromClipBounds = CGRectZero;
  if (shouldAnimate) {
    CALayer *linePres = self.lineHost.layer.presentationLayer != nil
                            ? self.lineHost.layer.presentationLayer
                            : self.lineHost.layer;
    CALayer *clipPres = self.litClipView.layer.presentationLayer != nil
                            ? self.litClipView.layer.presentationLayer
                            : self.litClipView.layer;
    fromLinePos = linePres.position;
    fromClipPos = clipPres.position;
    fromClipBounds = clipPres.bounds;
  }

  [self.lineHost.layer removeAnimationForKey:@"statusLyricPan"];
  [self.litClipView.layer removeAnimationForKey:@"statusLyricClipPos"];
  [self.litClipView.layer removeAnimationForKey:@"statusLyricClipBounds"];

  [CATransaction begin];
  [CATransaction setDisableActions:YES];
  self.lineHost.frame = lineRect;
  self.dimLabel.frame = localLabelRect;
  self.litClipView.frame = clipRect;
  self.litLabel.frame = localLabelRect;
  [CATransaction commit];

  if (shouldAnimate) {
    AnimateLinearPosition(self.lineHost.layer, fromLinePos, self.lineHost.layer.position,
                          @"statusLyricPan");
    AnimateLinearPosition(self.litClipView.layer, fromClipPos, self.litClipView.layer.position,
                          @"statusLyricClipPos");
    AnimateLinearBounds(self.litClipView.layer, fromClipBounds, self.litClipView.layer.bounds,
                        @"statusLyricClipBounds");
  }
}

- (void)rollFromSnapshot:(NSImage *)snapshotImage viewHeight:(CGFloat)viewH {
  if (self.ghostView != nil) {
    [self.ghostView removeFromSuperview];
    self.ghostView = nil;
  }
  if (snapshotImage == nil || ReduceMotionEnabled()) {
    [self.contentLayerHost.layer removeAllAnimations];
    self.contentLayerHost.layer.transform = CATransform3DIdentity;
    self.contentLayerHost.alphaValue = 1.0;
    return;
  }

  NSImageView *ghost = [[NSImageView alloc] initWithFrame:self.bounds];
  ghost.image = snapshotImage;
  ghost.wantsLayer = YES;
  self.ghostView = ghost;
  [self addSubview:ghost positioned:NSWindowBelow relativeTo:self.contentLayerHost];

  [self.contentLayerHost.layer removeAllAnimations];
  self.contentLayerHost.alphaValue = 0.0;

  CGFloat rollOffset = fmin(viewH * 0.45, 9.0);
  AnimateRollTransform(ghost.layer, 0.0, -rollOffset, @"statusLyricRollOut");
  AnimateRollTransform(self.contentLayerHost.layer, 7.0, 0.0, @"statusLyricRollIn");

  [NSAnimationContext
      runAnimationGroup:^(NSAnimationContext *ctx) {
        ctx.duration = kStatusLyricRollDuration;
        ctx.timingFunction = LyricEaseCurve();
        ctx.allowsImplicitAnimation = YES;
        ghost.alphaValue = 0.0;
        self.contentLayerHost.alphaValue = 1.0;
      }
      completionHandler:^{
        [ghost removeFromSuperview];
      }];
}

- (void)updateLineIndex:(int32_t)lineIndex text:(NSString *)text progress:(double)progress {
  double clamped = fmin(fmax(progress, 0.0), 1.0);
  NSString *safeText = text != nil ? text : @"";
  BOOL lineChanged =
      (lineIndex != self.currentLineIndex) || ![safeText isEqualToString:self.currentText];

  NSImage *oldSnapshot = nil;
  if (lineChanged && self.currentText.length > 0 && NSWidth(self.bounds) > 1.0 &&
      NSHeight(self.bounds) > 1.0 && !ReduceMotionEnabled()) {
    NSBitmapImageRep *rep =
        [self.contentLayerHost bitmapImageRepForCachingDisplayInRect:self.bounds];
    if (rep != nil) {
      [self.contentLayerHost cacheDisplayInRect:self.bounds toBitmapImageRep:rep];
      oldSnapshot = [[NSImage alloc] initWithSize:self.bounds.size];
      [oldSnapshot addRepresentation:rep];
    }
  }

  self.currentLineIndex = lineIndex;
  self.currentText = safeText;
  self.targetProgress = clamped;

  if (lineChanged) {
    self.dimLabel.stringValue = safeText;
    self.litLabel.stringValue = safeText;
    self.textWidth =
        safeText.length > 0
            ? ceil([self.dimLabel sizeThatFits:NSMakeSize(CGFLOAT_MAX, CGFLOAT_MAX)].width)
            : 0.0;
    self.visualProgress = clamped;
    [self applyFramesAnimated:NO];
    [self rollFromSnapshot:oldSnapshot viewHeight:NSHeight(self.bounds)];
    return;
  }

  BOOL smoothStep = clamped > self.visualProgress && (clamped - self.visualProgress) < 0.22;
  self.visualProgress = clamped;
  [self applyFramesAnimated:smoothStep];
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
