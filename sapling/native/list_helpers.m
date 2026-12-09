#import "list_helpers.h"

#import <objc/runtime.h>

#import "motion.h"
#import "sapling_internal.h"
#import "theme.h"

static const void *const kFluidHoverFlagKey = (const void *)&kFluidHoverFlagKey;
static const void *const kPillStripFlagKey = (const void *)&kPillStripFlagKey;

@implementation SaplingFlippedView
- (BOOL)isFlipped {
  return YES;
}
@end

@implementation SaplingInteractiveControlView
- (void)stateDidChangeAnimated:(BOOL)animated isPress:(BOOL)isPress {
  (void)animated;
  (void)isPress;
}

- (void)attachHoverScrollObserverIfNeeded {
  if (self.enclosingScrollView == nil) {
    return;
  }
  if (self.scrollObserver == nil) {
    __weak SaplingInteractiveControlView *weakSelf = self;
    self.scrollObserver = [[SaplingScrollClipObserver alloc]
        initWithHostView:self
         onBoundsChanged:^{
           SaplingInteractiveControlView *strongSelf = weakSelf;
           if (strongSelf == nil || !strongSelf.hovered) {
             [strongSelf.scrollObserver detach];
             return;
           }
           if (!SPLViewEffectivelyVisible(strongSelf)) {
             strongSelf.hovered = NO;
             [strongSelf.scrollObserver detach];
             [strongSelf stateDidChangeAnimated:NO isPress:NO];
             return;
           }
           NSPoint winPt = strongSelf.window.mouseLocationOutsideOfEventStream;
           NSPoint pt = [strongSelf convertPoint:winPt fromView:nil];
           NSRect vis = strongSelf.visibleRect;
           if (NSIsEmptyRect(vis) || !NSPointInRect(pt, vis)) {
             strongSelf.hovered = NO;
             [strongSelf.scrollObserver detach];
             [strongSelf stateDidChangeAnimated:YES isPress:NO];
           }
         }];
  }
  [self.scrollObserver attach];
}

- (void)resetInteractionState {
  [self.scrollObserver detach];
  if (self.hovered || self.pressed) {
    self.hovered = NO;
    self.pressed = NO;
    [self stateDidChangeAnimated:NO isPress:NO];
  }
}

- (void)viewDidMoveToWindow {
  [super viewDidMoveToWindow];
  if (self.window == nil) {
    [self resetInteractionState];
  }
}

- (void)updateTrackingAreas {
  [super updateTrackingAreas];
  if (self.tracking != nil) {
    [self removeTrackingArea:self.tracking];
  }
  self.tracking =
      [[NSTrackingArea alloc] initWithRect:self.bounds
                                   options:NSTrackingMouseEnteredAndExited |
                                           NSTrackingActiveAlways | NSTrackingInVisibleRect
                                     owner:self
                                  userInfo:nil];
  [self addTrackingArea:self.tracking];
}

- (void)mouseEntered:(NSEvent *)event {
  (void)event;
  if (!SPLViewEffectivelyVisible(self)) {
    return;
  }
  self.hovered = YES;
  [self attachHoverScrollObserverIfNeeded];
  [self stateDidChangeAnimated:YES isPress:NO];
}

- (void)mouseExited:(NSEvent *)event {
  (void)event;
  [self.scrollObserver detach];
  if (!self.hovered) {
    return;
  }
  self.hovered = NO;
  [self stateDidChangeAnimated:YES isPress:NO];
}

- (void)mouseDown:(NSEvent *)event {
  (void)event;
  self.pressed = YES;
  [self stateDidChangeAnimated:YES isPress:YES];
}

- (void)mouseDragged:(NSEvent *)event {
  NSPoint pt = [self convertPoint:event.locationInWindow fromView:nil];
  BOOL inside = NSPointInRect(pt, self.bounds);
  if (inside != self.pressed) {
    self.pressed = inside;
    [self stateDidChangeAnimated:YES isPress:YES];
  }
}

- (void)mouseUp:(NSEvent *)event {
  NSPoint pt = [self convertPoint:event.locationInWindow fromView:nil];
  BOOL fire = self.pressed && NSPointInRect(pt, self.bounds);
  self.pressed = NO;
  [self stateDidChangeAnimated:YES isPress:YES];
  if (fire && self.handler != 0) {
    SPLPostEvent(self.handler, "");
  }
}
@end

@implementation SaplingScrollClipObserver
- (instancetype)initWithHostView:(NSView *)hostView
                 onBoundsChanged:(void (^)(void))onBoundsChanged {
  self = [super init];
  if (self != nil) {
    _hostView = hostView;
    _onBoundsChanged = [onBoundsChanged copy];
  }
  return self;
}

- (void)dealloc {
  [self detach];
}

- (void)attach {
  NSScrollView *scroll = self.hostView != nil ? self.hostView.enclosingScrollView : nil;
  NSClipView *clip = scroll != nil ? scroll.contentView : nil;
  if (clip == self.observedClipView) {
    return;
  }
  [self detach];
  self.observedClipView = clip;
  if (clip != nil) {
    clip.postsBoundsChangedNotifications = YES;
    [[NSNotificationCenter defaultCenter] addObserver:self
                                             selector:@selector(handleBoundsChanged:)
                                                 name:NSViewBoundsDidChangeNotification
                                               object:clip];
  }
}

- (void)detach {
  if (self.observedClipView != nil) {
    [[NSNotificationCenter defaultCenter] removeObserver:self
                                                    name:NSViewBoundsDidChangeNotification
                                                  object:self.observedClipView];
    self.observedClipView = nil;
  }
}

- (void)handleBoundsChanged:(NSNotification *)note {
  (void)note;
  if (self.onBoundsChanged != nil) {
    self.onBoundsChanged();
  }
}
@end

@implementation SaplingFluidHoverController
- (instancetype)initWithHostView:(NSView *)hostView {
  self = [super init];
  if (self != nil) {
    _hostView = hostView;
    _litIndex = -1;
  }
  return self;
}

- (void)ensureLayer {
  NSView *host = self.hostView;
  if (host == nil || self.layer != nil) {
    return;
  }
  host.wantsLayer = YES;
  CALayer *hl = [CALayer layer];
  hl.zPosition = -10.0;
  hl.cornerCurve = kCACornerCurveContinuous;
  hl.cornerRadius = self.cornerRadius;
  hl.opacity = 0.0F;
  [host.layer insertSublayer:hl atIndex:0];
  self.layer = hl;
  [self refreshColors];
}

- (void)enableWithCornerRadius:(CGFloat)cornerRadius {
  self.enabled = YES;
  self.cornerRadius = cornerRadius > 0.0 ? cornerRadius : 10.0;
  SPLSetFluidHoverFlag(self.hostView, YES);
  [self ensureLayer];
  self.layer.cornerRadius = self.cornerRadius;
  [self refreshColors];
}

- (void)refreshColors {
  if (self.layer == nil || self.hostView == nil) {
    return;
  }
  [CATransaction begin];
  [CATransaction setDisableActions:YES];
  self.layer.backgroundColor = SPLFluidHoverFillColor(self.hostView.effectiveAppearance);
  [CATransaction commit];
}

- (void)snapToRect:(CGRect)rect {
  if (self.layer == nil) {
    return;
  }
  [self.layer removeAnimationForKey:@"fluidHoverPos.position"];
  [self.layer removeAnimationForKey:@"fluidHoverPos.bounds"];
  [CATransaction begin];
  [CATransaction setDisableActions:YES];
  self.layer.frame = rect;
  [CATransaction commit];
}

- (void)hideAnimated:(BOOL)animated {
  self.pointerInside = NO;
  self.litIndex = -1;
  self.litView = nil;
  if (self.layer != nil) {
    NSTimeInterval dur =
        (animated && SPLViewEffectivelyVisible(self.hostView)) ? kSaplingMotionFastExit : 0.0;
    SPLAnimateLayerOpacity(self.layer, 0.0F, dur, YES, @"fluidHoverOp");
  }
}

- (void)updateToRect:(CGRect)rect snap:(BOOL)snap itemChanged:(BOOL)itemChanged {
  if (!self.enabled || self.hostView == nil) {
    return;
  }
  [self ensureLayer];
  BOOL visible = SPLViewEffectivelyVisible(self.hostView);
  if (!self.pointerInside || self.layer.opacity < 0.01F) {
    [self snapToRect:rect];
    SPLAnimateLayerOpacity(self.layer, 1.0F, visible ? kSaplingMotionFast : 0.0, NO,
                           @"fluidHoverOp");
  } else if (snap) {
    [self snapToRect:rect];
  } else if (itemChanged) {
    SPLAnimateLayerFrame(self.layer, rect, visible ? kSaplingMotionFast : 0.0, 0.0, NO,
                         @"fluidHoverPos");
  }
  self.pointerInside = YES;
}
@end

void SPLSetFluidHoverFlag(NSView *host, BOOL enabled) {
  if (host == nil) {
    return;
  }
  objc_setAssociatedObject(host, kFluidHoverFlagKey, enabled ? @YES : nil,
                           OBJC_ASSOCIATION_RETAIN_NONATOMIC);
}

BOOL SPLHasFluidHoverFlag(NSView *host) {
  if (host == nil) {
    return NO;
  }
  return [objc_getAssociatedObject(host, kFluidHoverFlagKey) boolValue];
}

void SPLSetPillStripFlag(NSView *host, BOOL enabled) {
  if (host == nil) {
    return;
  }
  objc_setAssociatedObject(host, kPillStripFlagKey, enabled ? @YES : nil,
                           OBJC_ASSOCIATION_RETAIN_NONATOMIC);
}

BOOL SPLHasPillStripFlag(NSView *host) {
  if (host == nil) {
    return NO;
  }
  return [objc_getAssociatedObject(host, kPillStripFlagKey) boolValue];
}
