#import "pill_strip.h"

#import "list_helpers.h"
#import "motion.h"
#import "theme.h"

@implementation SaplingPillStripController
- (instancetype)initWithStackView:(NSStackView *)stackView {
  self = [super init];
  if (self != nil) {
    _stackView = stackView;
    _selectedIndex = -1;
    _hoveredIndex = -1;
  }
  return self;
}

- (void)ensureLayers {
  NSStackView *stack = self.stackView;
  if (stack == nil) {
    return;
  }
  stack.wantsLayer = YES;
  BOOL created = NO;
  if (self.hoverLayer == nil) {
    CALayer *hp = [CALayer layer];
    hp.zPosition = -9.0;
    hp.cornerCurve = kCACornerCurveContinuous;
    hp.cornerRadius = self.cornerRadius;
    hp.opacity = 0.0F;
    [stack.layer insertSublayer:hp atIndex:0];
    self.hoverLayer = hp;
    self.hoverTargetOpacity = 0.0F;
    self.hasHoverTargetOpacity = YES;
    created = YES;
  }
  if (self.selectedLayer == nil) {
    CALayer *sp = [CALayer layer];
    sp.zPosition = -8.0;
    sp.cornerCurve = kCACornerCurveContinuous;
    sp.cornerRadius = self.cornerRadius;
    sp.borderWidth = 0.75;
    sp.backgroundColor = [NSColor clearColor].CGColor;
    sp.borderColor = [NSColor clearColor].CGColor;
    sp.opacity = 0.0F;
    [stack.layer insertSublayer:sp above:self.hoverLayer];
    self.selectedLayer = sp;
    self.selectedTargetOpacity = 0.0F;
    self.hasSelectedTargetOpacity = YES;
    created = YES;
  }
  if (created) {
    [self refreshThemeColors];
  }
}

- (void)refreshThemeColors {
  NSStackView *stack = self.stackView;
  if (stack == nil) {
    return;
  }
  BOOL dark = SPLAppearanceIsDark(stack.effectiveAppearance);
  self.hasThemeColors = YES;
  self.lastThemeDark = dark;
  if (self.selectedLayer != nil) {
    [CATransaction begin];
    [CATransaction setDisableActions:YES];
    self.selectedLayer.backgroundColor =
        [NSColor.controlAccentColor colorWithAlphaComponent:0.15].CGColor;
    self.selectedLayer.borderColor =
        [NSColor.controlAccentColor colorWithAlphaComponent:0.35].CGColor;
    [CATransaction commit];
  }
  if (self.hoverLayer != nil) {
    CGColorRef hFill = dark ? [NSColor colorWithWhite:1.0 alpha:0.24].CGColor
                            : [NSColor colorWithWhite:0.0 alpha:0.16].CGColor;
    [CATransaction begin];
    [CATransaction setDisableActions:YES];
    self.hoverLayer.backgroundColor = hFill;
    [CATransaction commit];
  }
}

- (NSView *)pillViewAtIndex:(NSInteger)index {
  NSStackView *stack = self.stackView;
  if (stack == nil) {
    return nil;
  }
  NSArray<NSView *> *rows = stack.arrangedSubviews;
  if (index >= 0 && index < (NSInteger)rows.count) {
    NSView *v = rows[(NSUInteger)index];
    if (!v.hidden && NSWidth(v.frame) > 1.0) {
      return v;
    }
  }
  return nil;
}

- (NSView *)selectedPillView {
  return [self pillViewAtIndex:self.selectedIndex];
}

static void ApplyLayerTargetOpacity(CALayer *layer, float opacity, BOOL animated, BOOL isExit,
                                    NSString *animKey, float *cachedTarget, BOOL *hasCachedTarget) {
  if (layer == nil) {
    return;
  }
  if (!animated) {
    [layer removeAnimationForKey:animKey];
    [CATransaction begin];
    [CATransaction setDisableActions:YES];
    layer.opacity = opacity;
    [CATransaction commit];
    *cachedTarget = opacity;
    *hasCachedTarget = YES;
    return;
  }
  if (*hasCachedTarget && fabsf(*cachedTarget - opacity) < 0.005F) {
    return;
  }
  *cachedTarget = opacity;
  *hasCachedTarget = YES;
  SPLAnimateLayerOpacity(layer, opacity, isExit ? kSaplingMotionFastExit : kSaplingMotionFast,
                         isExit, animKey);
}

- (void)setHoverOpacity:(float)opacity animated:(BOOL)animated isExit:(BOOL)isExit {
  ApplyLayerTargetOpacity(self.hoverLayer, opacity, animated, isExit, @"pillHoverOp",
                          &_hoverTargetOpacity, &_hasHoverTargetOpacity);
}

- (void)setSelectedOpacity:(float)opacity animated:(BOOL)animated isExit:(BOOL)isExit {
  ApplyLayerTargetOpacity(self.selectedLayer, opacity, animated, isExit, @"pillSelOp",
                          &_selectedTargetOpacity, &_hasSelectedTargetOpacity);
}

- (void)snapHoverToRect:(CGRect)rect {
  self.hoverTargetFrame = rect;
  self.hasHoverTargetFrame = YES;
  if (self.hoverLayer == nil) {
    return;
  }
  [self.hoverLayer removeAnimationForKey:@"pillHoverPos.position"];
  [self.hoverLayer removeAnimationForKey:@"pillHoverPos.bounds"];
  [CATransaction begin];
  [CATransaction setDisableActions:YES];
  self.hoverLayer.frame = rect;
  [CATransaction commit];
}

- (void)setHoveredPill:(NSView *)nextPill animated:(BOOL)animated {
  NSView *prevPill = self.hoveredPillView;
  self.hoveredPillView = nextPill;
  if (prevPill != nil && prevPill != nextPill) {
    SPLGlassPillSetStripHovered(prevPill, NO, animated);
  }
  if (nextPill != nil) {
    SPLGlassPillSetStripHovered(nextPill, YES, animated);
  }
}

- (void)resetImmediate {
  self.pointerInside = NO;
  self.hoveredIndex = -1;
  self.hoverTargetFrame = CGRectZero;
  self.hasHoverTargetFrame = NO;
  [self setHoveredPill:nil animated:NO];
  if (self.hoverLayer != nil) {
    [self.hoverLayer removeAnimationForKey:@"pillHoverPos.position"];
    [self.hoverLayer removeAnimationForKey:@"pillHoverPos.bounds"];
    [self setHoverOpacity:0.0F animated:NO isExit:YES];
  }
  if (self.selectedLayer != nil && [self selectedPillView] != nil) {
    [self setSelectedOpacity:1.0F animated:NO isExit:NO];
  }
}

- (void)configureSelectedIndex:(NSInteger)selectedIndex cornerRadius:(CGFloat)cornerRadius {
  NSStackView *stack = self.stackView;
  if (stack == nil) {
    return;
  }
  BOOL wasEnabled = self.enabled;
  NSInteger prevIdx = self.selectedIndex;
  self.enabled = YES;
  self.cornerRadius = cornerRadius > 0.0 ? cornerRadius : 14.0;
  self.selectedIndex = selectedIndex;
  SPLSetPillStripFlag(stack, YES);
  [self ensureLayers];
  self.hoverLayer.cornerRadius = self.cornerRadius;
  self.selectedLayer.cornerRadius = self.cornerRadius;
  [self refreshThemeColors];
  if (!wasEnabled) {
    [stack updateTrackingAreas];
    for (NSView *sub in stack.arrangedSubviews) {
      [sub viewDidMoveToSuperview];
    }
  }
  NSView *selView = [self selectedPillView];
  if (selView != nil && self.initialized && prevIdx != selectedIndex &&
      SPLViewEffectivelyVisible(stack)) {
    self.selectedTargetFrame = selView.frame;
    SPLAnimateLayerFrame(self.selectedLayer, selView.frame, kSaplingMotionModerate, 0.0, NO,
                         @"saplingSelPill");
    float targetOp = (self.pointerInside && self.hoveredIndex != selectedIndex) ? 0.85F : 1.0F;
    [self setSelectedOpacity:targetOp animated:YES isExit:NO];
  } else {
    stack.needsLayout = YES;
  }
}

- (void)syncLayout {
  if (!self.enabled) {
    return;
  }
  [self ensureLayers];
  NSStackView *stack = self.stackView;
  if (stack != nil) {
    BOOL dark = SPLAppearanceIsDark(stack.effectiveAppearance);
    if (!self.hasThemeColors || self.lastThemeDark != dark) {
      [self refreshThemeColors];
    }
  }
  if (self.pointerInside && self.hoveredIndex >= 0) {
    NSView *hovView = [self pillViewAtIndex:self.hoveredIndex];
    if (hovView != nil) {
      if (!self.hasHoverTargetFrame || !CGRectEqualToRect(hovView.frame, self.hoverTargetFrame)) {
        [self snapHoverToRect:hovView.frame];
      }
      [self setHoveredPill:hovView animated:NO];
    } else {
      [self resetImmediate];
    }
  }
  NSView *selView = [self selectedPillView];
  if (selView != nil) {
    if (!self.initialized || !CGRectEqualToRect(selView.frame, self.selectedTargetFrame)) {
      self.selectedTargetFrame = selView.frame;
      self.initialized = YES;
      [self.selectedLayer removeAnimationForKey:@"saplingSelPill.position"];
      [self.selectedLayer removeAnimationForKey:@"saplingSelPill.bounds"];
      [CATransaction begin];
      [CATransaction setDisableActions:YES];
      self.selectedLayer.frame = selView.frame;
      [CATransaction commit];
      float selOp = (self.pointerInside && self.hoveredIndex != self.selectedIndex) ? 0.85F : 1.0F;
      [self setSelectedOpacity:selOp animated:NO isExit:NO];
    }
  } else {
    self.initialized = NO;
    self.selectedTargetFrame = CGRectZero;
    [self setSelectedOpacity:0.0F animated:NO isExit:YES];
  }
}

- (void)updateHoverAtPoint:(NSPoint)pt nearestRow:(NSView *)target nearestIdx:(NSInteger)idx {
  (void)pt;
  if (!self.enabled || self.stackView == nil) {
    return;
  }
  [self ensureLayers];
  NSView *selView = [self selectedPillView];
  BOOL visible = SPLViewEffectivelyVisible(self.stackView);
  if (target == nil || idx < 0 || NSIsEmptyRect(target.frame)) {
    self.pointerInside = NO;
    self.hoveredIndex = -1;
    self.hoverTargetFrame = CGRectZero;
    self.hasHoverTargetFrame = NO;
    [self setHoveredPill:nil animated:visible];
    [self setHoverOpacity:0.0F animated:YES isExit:YES];
    [self setSelectedOpacity:(selView != nil ? 1.0F : 0.0F) animated:YES isExit:YES];
    return;
  }
  [self setHoveredPill:target animated:visible];
  if (!self.pointerInside || !self.hasHoverTargetOpacity || self.hoverTargetOpacity < 0.01F) {
    [self snapHoverToRect:target.frame];
    [self setHoverOpacity:0.40F animated:visible isExit:NO];
  } else if (idx != self.hoveredIndex || !self.hasHoverTargetFrame ||
             !CGRectEqualToRect(target.frame, self.hoverTargetFrame)) {
    self.hoverTargetFrame = target.frame;
    self.hasHoverTargetFrame = YES;
    SPLAnimateLayerFrame(self.hoverLayer, target.frame, visible ? kSaplingMotionFast : 0.0, 0.0, NO,
                         @"pillHoverPos");
  }
  self.pointerInside = YES;
  self.hoveredIndex = idx;
  if (selView != nil) {
    float selOp = (idx != self.selectedIndex) ? 0.85F : 1.0F;
    [self setSelectedOpacity:selOp animated:visible isExit:NO];
  }
}

- (void)handleMouseExit {
  if (!self.enabled || self.stackView == nil) {
    return;
  }
  self.pointerInside = NO;
  self.hoveredIndex = -1;
  self.hoverTargetFrame = CGRectZero;
  self.hasHoverTargetFrame = NO;
  NSView *selView = [self selectedPillView];
  BOOL visible = SPLViewEffectivelyVisible(self.stackView);
  [self setHoveredPill:nil animated:visible];
  [self setHoverOpacity:0.0F animated:visible isExit:YES];
  if (selView != nil) {
    [self setSelectedOpacity:1.0F animated:visible isExit:YES];
  }
}
@end
