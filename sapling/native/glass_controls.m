#import "list_helpers.h"
#import "motion.h"
#import "sapling_internal.h"
#import "theme.h"

#include <math.h>

@interface SaplingGlassButton : SaplingInteractiveControlView
@property(nonatomic, copy) NSString *symbolName;
@property(nonatomic, assign) double sizePt;
@property(nonatomic, assign) BOOL prominent;
@property(nonatomic, assign) int32_t tintRole;
@property(nonatomic, assign) double glyphOffsetX;
@property(nonatomic, strong) CALayer *surfaceLayer;
@property(nonatomic, strong) CALayer *glyphLayer;
@property(nonatomic, assign) NSSize lastSyncedSize;
@end

@implementation SaplingGlassButton
- (NSSize)intrinsicContentSize {
  return NSMakeSize(self.sizePt, self.sizePt);
}

- (void)ensureLayers {
  self.wantsLayer = YES;
  self.layer.masksToBounds = NO;
  if (self.surfaceLayer == nil) {
    CALayer *sl = [CALayer layer];
    sl.borderWidth = 0.5;
    sl.backgroundColor = [NSColor clearColor].CGColor;
    sl.borderColor = [NSColor clearColor].CGColor;
    [self.layer addSublayer:sl];
    self.surfaceLayer = sl;
  }
  if (self.glyphLayer == nil) {
    CALayer *gl = [CALayer layer];
    gl.contentsGravity = kCAGravityResizeAspect;
    gl.zPosition = 2.0;
    [self.layer addSublayer:gl];
    self.glyphLayer = gl;
  }
}

- (void)syncSurfaceAnimated:(BOOL)animated isPressTransition:(BOOL)isPress {
  [self ensureLayers];
  self.lastSyncedSize = self.bounds.size;
  BOOL dark = SPLAppearanceIsDark(self.effectiveAppearance);
  CGColorRef fill = NULL;
  CGColorRef stroke = NULL;
  if (self.prominent) {
    if (dark) {
      CGFloat a = 0.16;
      if (self.pressed) {
        a = 0.32;
      } else if (self.hovered) {
        a = 0.24;
      }
      fill = [NSColor colorWithWhite:1.0 alpha:a].CGColor;
      stroke = [NSColor colorWithWhite:1.0 alpha:(self.hovered ? 0.28 : 0.18)].CGColor;
    } else {
      CGFloat a = 0.82;
      if (self.pressed) {
        a = 0.70;
      } else if (self.hovered) {
        a = 0.92;
      }
      fill = [NSColor colorWithWhite:1.0 alpha:a].CGColor;
      stroke = [NSColor colorWithWhite:0.0 alpha:0.08].CGColor;
    }
  } else if (self.hovered || self.pressed) {
    fill = dark ? [NSColor colorWithWhite:1.0 alpha:(self.pressed ? 0.18 : 0.10)].CGColor
                : [NSColor colorWithWhite:0.0 alpha:(self.pressed ? 0.12 : 0.06)].CGColor;
  }

  CGRect baseRect = NSInsetRect(self.bounds, 0.5, 0.5);
  CGRect surfRect = self.pressed ? NSInsetRect(baseRect, 1.0, 1.0) : baseRect;
  [CATransaction begin];
  [CATransaction setDisableActions:YES];
  self.surfaceLayer.cornerRadius = NSHeight(surfRect) * 0.5;
  [CATransaction commit];

  BOOL vis = animated && SPLViewEffectivelyVisible(self);
  NSTimeInterval frameDur = 0.0;
  if (vis && isPress) {
    frameDur = self.pressed ? kSaplingMotionFast : kSaplingMotionPressRelease;
  }
  if (frameDur > 0.0) {
    SPLAnimateLayerFrame(self.surfaceLayer, surfRect, frameDur, 0.0, NO, @"btnPress");
  } else {
    [CATransaction begin];
    [CATransaction setDisableActions:YES];
    self.surfaceLayer.frame = surfRect;
    [CATransaction commit];
  }
  NSTimeInterval colorDur = 0.0;
  if (vis) {
    colorDur = (self.hovered || self.pressed) ? kSaplingMotionFast : kSaplingMotionFastExit;
  }
  SPLAnimateLayerColor(self.surfaceLayer, @"backgroundColor", fill,
                       isPress ? kSaplingMotionFast : colorDur, @"btnFill");
  SPLAnimateLayerColor(self.surfaceLayer, @"borderColor", stroke, colorDur, @"btnStroke");
}

- (void)syncGlyphSwapAnimated:(BOOL)swapSymbol {
  [self ensureLayers];
  self.lastSyncedSize = self.bounds.size;
  CGFloat pt = self.prominent ? round(self.sizePt * 0.43) : fmax(12.0, round(self.sizePt * 0.48));
  NSFontWeight wt = self.prominent ? NSFontWeightBold : NSFontWeightSemibold;
  NSColor *glyphColor = SPLResolveColor(self.tintRole);
  CGFloat backing = self.window.backingScaleFactor;
  CGFloat scale = backing > 0.0 ? backing : 2.0;
  NSSize sz = NSZeroSize;
  id contents = SPLTintedSymbolContents(self.symbolName, pt, wt, glyphColor,
                                        self.effectiveAppearance, scale, &sz);
  self.glyphLayer.contentsScale = scale;
  CGRect glyphRect =
      CGRectMake(floor((NSWidth(self.bounds) - sz.width) * 0.5) + self.glyphOffsetX,
                 floor((NSHeight(self.bounds) - sz.height) * 0.5), sz.width, sz.height);
  SPLCrossfadeGlyphLayer(self, self.layer, self.glyphLayer, contents, glyphRect, swapSymbol);
}

- (void)syncLayersAnimated:(BOOL)animated {
  [self syncSurfaceAnimated:animated isPressTransition:NO];
  [self syncGlyphSwapAnimated:NO];
}

- (void)layout {
  [super layout];
  if (!NSEqualSizes(self.bounds.size, self.lastSyncedSize)) {
    [self syncLayersAnimated:NO];
  }
}

- (void)viewDidMoveToWindow {
  [super viewDidMoveToWindow];
  [self syncLayersAnimated:NO];
}

- (void)viewDidChangeEffectiveAppearance {
  [super viewDidChangeEffectiveAppearance];
  [self syncLayersAnimated:NO];
}

- (void)stateDidChangeAnimated:(BOOL)animated isPress:(BOOL)isPress {
  [self syncSurfaceAnimated:animated isPressTransition:isPress];
}
@end

int64_t SPLGlassButtonCreate(const char *symbol, double sizePt, bool prominent, double glyphOffsetX,
                             uint64_t handler) {
  SaplingGlassButton *btn = [[SaplingGlassButton alloc] init];
  btn.translatesAutoresizingMaskIntoConstraints = NO;
  btn.symbolName = SPLStringFromUTF8(symbol);
  btn.sizePt = sizePt > 0.0 ? sizePt : 30.0;
  btn.prominent = prominent ? YES : NO;
  btn.tintRole = 0;
  btn.glyphOffsetX = glyphOffsetX;
  btn.handler = handler;
  SPLSetViewInteractiveSurface(btn, YES);
  [btn setContentHuggingPriority:NSLayoutPriorityRequired
                  forOrientation:NSLayoutConstraintOrientationHorizontal];
  [btn setContentCompressionResistancePriority:NSLayoutPriorityRequired
                                forOrientation:NSLayoutConstraintOrientationHorizontal];
  [btn.widthAnchor constraintEqualToConstant:btn.sizePt].active = YES;
  [btn.heightAnchor constraintEqualToConstant:btn.sizePt].active = YES;
  [btn syncLayersAnimated:NO];
  return SPLPutHandle(btn);
}

void SPLGlassButtonSetSymbol(int64_t handle, const char *symbol) {
  id obj = SPLGetHandle(handle);
  if (![obj isKindOfClass:[SaplingGlassButton class]]) {
    return;
  }
  SaplingGlassButton *btn = (SaplingGlassButton *)obj;
  NSString *nextSym = SPLStringFromUTF8(symbol);
  if ([btn.symbolName isEqualToString:nextSym]) {
    return;
  }
  BOOL swap = btn.symbolName.length > 0 && nextSym.length > 0;
  btn.symbolName = nextSym;
  [btn syncGlyphSwapAnimated:swap];
}

void SPLGlassButtonSetTint(int64_t handle, int32_t colorRole) {
  id obj = SPLGetHandle(handle);
  if (![obj isKindOfClass:[SaplingGlassButton class]]) {
    return;
  }
  SaplingGlassButton *btn = (SaplingGlassButton *)obj;
  if (btn.tintRole == colorRole) {
    return;
  }
  btn.tintRole = colorRole;
  [btn syncGlyphSwapAnimated:NO];
}

void SPLGlassButtonSetGlyphOffset(int64_t handle, double offsetX) {
  id obj = SPLGetHandle(handle);
  if (![obj isKindOfClass:[SaplingGlassButton class]]) {
    return;
  }
  SaplingGlassButton *btn = (SaplingGlassButton *)obj;
  if (fabs(btn.glyphOffsetX - offsetX) < 0.01) {
    return;
  }
  btn.glyphOffsetX = offsetX;
  [btn syncGlyphSwapAnimated:NO];
}

static NSFont *PillLabelFont(void) {
  static NSFont *font = nil;
  static dispatch_once_t once;
  dispatch_once(&once, ^{
    font = [NSFont systemFontOfSize:12.5 weight:NSFontWeightMedium];
  });
  return font;
}

@interface SaplingGlassPill : SaplingInteractiveControlView
@property(nonatomic, copy) NSString *title;
@property(nonatomic, assign) BOOL active;
@property(nonatomic, assign) BOOL stripHovered;
@property(nonatomic, strong) CALayer *surfaceLayer;
@property(nonatomic, strong) NSTextField *labelView;
@property(nonatomic, assign) CGFloat cachedTitleWidth;
@property(nonatomic, assign) NSSize lastSyncedSize;
@property(nonatomic, assign) BOOL lastInStrip;
@end

@implementation SaplingGlassPill
- (instancetype)initWithFrame:(NSRect)frameRect {
  self = [super initWithFrame:frameRect];
  if (self != nil) {
    _cachedTitleWidth = -1.0;
  }
  return self;
}

- (NSSize)intrinsicContentSize {
  if (self.cachedTitleWidth < 0.0) {
    NSString *str = self.title != nil ? self.title : @"";
    self.cachedTitleWidth =
        str.length > 0
            ? ceil([str sizeWithAttributes:@{NSFontAttributeName : PillLabelFont()}].width)
            : 0.0;
  }
  return NSMakeSize(fmax(44.0, self.cachedTitleWidth + 20.0), 28.0);
}

- (void)ensureLayers {
  self.wantsLayer = YES;
  self.layer.masksToBounds = NO;
  if (self.surfaceLayer == nil) {
    CALayer *sl = [CALayer layer];
    sl.borderWidth = 0.75;
    sl.cornerCurve = kCACornerCurveContinuous;
    sl.backgroundColor = [NSColor clearColor].CGColor;
    sl.borderColor = [NSColor clearColor].CGColor;
    [self.layer insertSublayer:sl atIndex:0];
    self.surfaceLayer = sl;
  }
  if (self.labelView == nil) {
    NSTextField *lbl = [NSTextField labelWithString:@""];
    lbl.translatesAutoresizingMaskIntoConstraints = NO;
    lbl.alignment = NSTextAlignmentCenter;
    lbl.font = PillLabelFont();
    lbl.drawsBackground = NO;
    lbl.bordered = NO;
    lbl.usesSingleLineMode = YES;
    [self addSubview:lbl];
    [NSLayoutConstraint activateConstraints:@[
      [lbl.centerXAnchor constraintEqualToAnchor:self.centerXAnchor],
      [lbl.centerYAnchor constraintEqualToAnchor:self.centerYAnchor],
      [lbl.leadingAnchor constraintGreaterThanOrEqualToAnchor:self.leadingAnchor constant:8.0],
      [lbl.trailingAnchor constraintLessThanOrEqualToAnchor:self.trailingAnchor constant:-8.0],
    ]];
    self.labelView = lbl;
  }
}

- (void)resetInteractionState {
  BOOL hadStripHover = self.stripHovered;
  self.stripHovered = NO;
  if (hadStripHover && !self.hovered && !self.pressed) {
    [self stateDidChangeAnimated:NO isPress:NO];
  }
  [super resetInteractionState];
}

- (void)syncLayersAnimated:(BOOL)animated isPressTransition:(BOOL)isPress {
  [self ensureLayers];
  NSString *nextTitle = self.title != nil ? self.title : @"";
  if (![self.labelView.stringValue isEqualToString:nextTitle]) {
    self.labelView.stringValue = nextTitle;
  }
  BOOL inStrip = SPLHasPillStripFlag(self.superview);
  self.lastSyncedSize = self.bounds.size;
  self.lastInStrip = inStrip;
  BOOL lit = inStrip ? self.stripHovered : self.hovered;
  NSColor *textColor = nil;
  if (self.active) {
    textColor = NSColor.controlAccentColor;
  } else {
    textColor = lit ? NSColor.labelColor : NSColor.secondaryLabelColor;
  }

  CGColorRef fill = NULL;
  CGColorRef stroke = NULL;
  if (!inStrip) {
    BOOL dark = SPLAppearanceIsDark(self.effectiveAppearance);
    if (self.active) {
      CGFloat activeAlpha = 0.15;
      if (self.pressed) {
        activeAlpha = 0.26;
      } else if (self.hovered) {
        activeAlpha = 0.20;
      }
      fill = [NSColor.controlAccentColor colorWithAlphaComponent:activeAlpha].CGColor;
      stroke = [NSColor.controlAccentColor colorWithAlphaComponent:0.35].CGColor;
    } else if (dark) {
      CGFloat darkAlpha = 0.08;
      if (self.pressed) {
        darkAlpha = 0.20;
      } else if (self.hovered) {
        darkAlpha = 0.14;
      }
      fill = [NSColor colorWithWhite:1.0 alpha:darkAlpha].CGColor;
    } else {
      CGFloat lightAlpha = 0.05;
      if (self.pressed) {
        lightAlpha = 0.14;
      } else if (self.hovered) {
        lightAlpha = 0.09;
      }
      fill = [NSColor colorWithWhite:0.0 alpha:lightAlpha].CGColor;
    }
  }

  BOOL vis = animated && SPLViewEffectivelyVisible(self);
  if (vis) {
    [NSAnimationContext
        runAnimationGroup:^(NSAnimationContext *ctx) {
          ctx.duration = (lit || self.active) ? kSaplingMotionFast : kSaplingMotionFastExit;
          ctx.timingFunction = SPLEaseStandard();
          self.labelView.animator.textColor = textColor;
        }
        completionHandler:nil];
  } else {
    self.labelView.textColor = textColor;
  }

  CGRect baseRect = NSInsetRect(self.bounds, 0.5, 0.5);
  CGRect surfRect = (!inStrip && self.pressed) ? NSInsetRect(baseRect, 1.0, 1.0) : baseRect;
  [CATransaction begin];
  [CATransaction setDisableActions:YES];
  self.surfaceLayer.cornerRadius = NSHeight(surfRect) * 0.5;
  [CATransaction commit];
  NSTimeInterval frameDur = 0.0;
  if (vis && !inStrip && isPress) {
    frameDur = self.pressed ? kSaplingMotionFast : kSaplingMotionPressRelease;
  }
  if (frameDur > 0.0) {
    SPLAnimateLayerFrame(self.surfaceLayer, surfRect, frameDur, 0.0, NO, @"pillPress");
  } else {
    [CATransaction begin];
    [CATransaction setDisableActions:YES];
    self.surfaceLayer.frame = surfRect;
    [CATransaction commit];
  }
  NSTimeInterval colorDur = 0.0;
  if (vis && !inStrip) {
    colorDur =
        (self.hovered || self.pressed || self.active) ? kSaplingMotionFast : kSaplingMotionFastExit;
  }
  SPLAnimateLayerColor(self.surfaceLayer, @"backgroundColor", fill, colorDur, @"pillFill");
  SPLAnimateLayerColor(self.surfaceLayer, @"borderColor", stroke, colorDur, @"pillStroke");
}

- (void)layout {
  [super layout];
  BOOL inStrip = SPLHasPillStripFlag(self.superview);
  if (!NSEqualSizes(self.bounds.size, self.lastSyncedSize) || self.lastInStrip != inStrip) {
    [self syncLayersAnimated:NO isPressTransition:NO];
  }
}

- (void)viewDidMoveToSuperview {
  [super viewDidMoveToSuperview];
  [self syncLayersAnimated:NO isPressTransition:NO];
}

- (void)viewDidMoveToWindow {
  [super viewDidMoveToWindow];
  [self syncLayersAnimated:NO isPressTransition:NO];
}

- (void)viewDidChangeEffectiveAppearance {
  [super viewDidChangeEffectiveAppearance];
  [self syncLayersAnimated:NO isPressTransition:NO];
}

- (void)stateDidChangeAnimated:(BOOL)animated isPress:(BOOL)isPress {
  [self syncLayersAnimated:animated isPressTransition:isPress];
}
@end

int64_t SPLGlassPillCreate(const char *title, uint64_t handler) {
  SaplingGlassPill *pill = [[SaplingGlassPill alloc] init];
  pill.translatesAutoresizingMaskIntoConstraints = NO;
  pill.title = SPLStringFromUTF8(title);
  pill.handler = handler;
  SPLSetViewInteractiveSurface(pill, YES);
  [pill setContentHuggingPriority:NSLayoutPriorityRequired
                   forOrientation:NSLayoutConstraintOrientationHorizontal];
  [pill setContentCompressionResistancePriority:NSLayoutPriorityRequired
                                 forOrientation:NSLayoutConstraintOrientationHorizontal];
  [pill.heightAnchor constraintEqualToConstant:28.0].active = YES;
  [pill syncLayersAnimated:NO isPressTransition:NO];
  return SPLPutHandle(pill);
}

void SPLGlassPillSetTitle(int64_t handle, const char *title) {
  id obj = SPLGetHandle(handle);
  if (![obj isKindOfClass:[SaplingGlassPill class]]) {
    return;
  }
  SaplingGlassPill *pill = (SaplingGlassPill *)obj;
  NSString *nextTitle = SPLStringFromUTF8(title);
  if ([pill.title isEqualToString:nextTitle]) {
    return;
  }
  pill.title = nextTitle;
  pill.cachedTitleWidth = -1.0;
  [pill invalidateIntrinsicContentSize];
  [pill syncLayersAnimated:NO isPressTransition:NO];
}

void SPLGlassPillSetActive(int64_t handle, bool active) {
  id obj = SPLGetHandle(handle);
  if (![obj isKindOfClass:[SaplingGlassPill class]]) {
    return;
  }
  SaplingGlassPill *pill = (SaplingGlassPill *)obj;
  BOOL nextActive = active ? YES : NO;
  if (pill.active == nextActive) {
    return;
  }
  pill.active = nextActive;
  [pill syncLayersAnimated:YES isPressTransition:NO];
}

void SPLGlassPillSetStripHovered(NSView *view, BOOL hovered, BOOL animated) {
  if (![view isKindOfClass:[SaplingGlassPill class]]) {
    return;
  }
  SaplingGlassPill *pill = (SaplingGlassPill *)view;
  if (pill.stripHovered == hovered) {
    return;
  }
  pill.stripHovered = hovered;
  [pill syncLayersAnimated:animated isPressTransition:NO];
}
