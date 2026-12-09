#import "unimusic_app.h"

#import <AppKit/AppKit.h>
#import <QuartzCore/QuartzCore.h>
#include <math.h>

#import "sapling_bridge.h"

static const CGFloat kStatusLyricPadX = 8.0;
static const NSTimeInterval kStatusLyricRollDuration = 0.24;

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

@interface UniStatusLyricView : NSView
@property(nonatomic, strong) UniFlippedStatusView *contentLayerHost;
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
    _litClipView = [[UniFlippedStatusView alloc] initWithFrame:NSZeroRect];
    _litClipView.wantsLayer = YES;
    _litClipView.layer.masksToBounds = YES;
    _litLabel = MakeStatusLyricLabel([NSColor labelColor]);

    [_contentLayerHost addSubview:_dimLabel];
    [_contentLayerHost addSubview:_litClipView];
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
    offsetX = kStatusLyricPadX - floor((CGFloat)panFrac * overflow);
  } else {
    offsetX = floor((viewW - labelW) * 0.5);
    if (offsetX < kStatusLyricPadX) {
      offsetX = kStatusLyricPadX;
    }
  }

  CGRect labelRect = NSMakeRect(offsetX, labelY, fmax(labelW, 1.0), labelH);
  CGFloat clipW = floor(labelW * (CGFloat)self.visualProgress);
  if (clipW < 0.0) {
    clipW = 0.0;
  } else if (clipW > labelW) {
    clipW = labelW;
  }
  CGRect clipRect = NSMakeRect(offsetX, labelY, clipW, labelH);
  CGRect litLocalRect = NSMakeRect(0.0, 0.0, fmax(labelW, 1.0), labelH);

  if (animated && !ReduceMotionEnabled()) {
    [NSAnimationContext
        runAnimationGroup:^(NSAnimationContext *ctx) {
          ctx.duration = 0.11;
          ctx.timingFunction =
              [CAMediaTimingFunction functionWithName:kCAMediaTimingFunctionLinear];
          ctx.allowsImplicitAnimation = YES;
          self.dimLabel.frame = labelRect;
          self.litClipView.frame = clipRect;
          self.litLabel.frame = litLocalRect;
        }
        completionHandler:nil];
  } else {
    [CATransaction begin];
    [CATransaction setDisableActions:YES];
    self.dimLabel.frame = labelRect;
    self.litClipView.frame = clipRect;
    self.litLabel.frame = litLocalRect;
    [CATransaction commit];
  }
}

- (void)rollFromSnapshot:(NSData *)snapshotData viewHeight:(CGFloat)viewH {
  if (self.ghostView != nil) {
    [self.ghostView removeFromSuperview];
    self.ghostView = nil;
  }
  if (snapshotData == nil || ReduceMotionEnabled()) {
    return;
  }
  NSImage *snapImg = [[NSImage alloc] initWithData:snapshotData];
  if (snapImg == nil) {
    return;
  }

  NSImageView *ghost = [[NSImageView alloc] initWithFrame:self.bounds];
  ghost.image = snapImg;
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

  NSData *oldSnapshot = nil;
  if (lineChanged && self.currentText.length > 0 && NSWidth(self.bounds) > 1.0 &&
      NSHeight(self.bounds) > 1.0 && !ReduceMotionEnabled()) {
    NSBitmapImageRep *rep =
        [self.contentLayerHost bitmapImageRepForCachingDisplayInRect:self.bounds];
    if (rep != nil) {
      [self.contentLayerHost cacheDisplayInRect:self.bounds toBitmapImageRep:rep];
      oldSnapshot = [rep representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
    }
  }

  self.currentLineIndex = lineIndex;
  self.currentText = safeText;
  self.targetProgress = clamped;

  if (lineChanged) {
    self.dimLabel.stringValue = safeText;
    self.litLabel.stringValue = safeText;
    NSFont *font = self.dimLabel.font;
    self.textWidth =
        font != nil ? ceil([safeText sizeWithAttributes:@{NSFontAttributeName : font}].width) : 0.0;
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
